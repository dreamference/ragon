//! The guarded launchd services of a Mac while an update or a rollback stops and starts them (§7 of the
//! spec, tracker #1252). Nothing here needs the launcher. What Windows needs as well is in `stopping.rs`.

use crate::boot::{Tool, is_off};
use crate::entries::{Entries, Original};
use crate::files::at;
use crate::stopping::{self, Part, answers};
use crate::{Entry, Layout, Result, os};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// `LAUNCHD_LABEL` of the web server's crate and of the automations' one.
const WEB: &str = "ai.dreamference.ragon-web";
const AUTOMATIONS: &str = "ai.dreamference.ragon-automations";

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
}

impl Services<'_> {
    /// The services that a rollback stops.
    pub fn loaded(&self) -> Result<Vec<String>> {
        let running = self.running()?;
        Ok(running.into_iter().map(|service| service.label).collect())
    }

    /// Whether the model is loaded now, so that it loads again.
    pub fn model(&self) -> Result<bool> {
        let running = self.running()?;
        Ok(running
            .iter()
            .any(|service| stopping::is_node(&service.args)))
    }

    /// Names a job, or a session of a person, that a stop would end.
    pub fn busy(&self) -> Result<()> {
        let services = self.all()?;
        for service in &services {
            if stopping::is_node(&service.args) {
                stopping::no_job(&service.args)?;
            }
        }
        let mut own = Vec::new();
        for service in &services {
            own.extend(self.print(service)?.as_deref().and_then(process));
        }
        let agents = self.agents();
        let all = os::programs().map_err(|error| format!("the running programs: {error}"))?;
        stopping::no_session(
            &own,
            &agents,
            |path| self.part(path),
            &all,
            std::process::id(),
        )
    }

    /// The client's own agents of the user in front of this Mac that run now, and what a refusal says about
    /// each. They are not stopped here: their definitions belong to the user, so root cannot trust them for
    /// the start that has to follow (tracker #1937).
    fn agents(&self) -> Vec<(u32, String)> {
        let Some(user) = self.session else {
            return Vec::new();
        };
        let known = [
            (WEB, Some("ragon web stop"), "ragon web start"),
            (AUTOMATIONS, None, "ragon automations enable"),
        ];
        let mut found = Vec::new();
        for (label, stop, start) in known {
            let target = format!("gui/{user}/{label}");
            // Without an answer the refusal names only the process.
            let answer = (self.tool)(&["print", &target]).ok();
            if let Some(id) = answer.as_deref().and_then(process) {
                let stop = stop.map_or(format!("launchctl bootout {target}"), String::from);
                let why = format!("stop it with `{stop}`, and start it with `{start}` afterwards");
                found.push((id, why));
            }
        }
        found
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

    /// Stop what runs. Repeatable.
    pub fn stop(&self) -> Result<()> {
        let running = self.running()?;
        let labels = running.iter().map(|service| service.label.clone());
        stopping::will_stop(self.layout, labels.collect())?;
        for service in &running {
            // It also fails when the service is still on its way out. What follows is what counts.
            let _ = (self.tool)(&["bootout", &service.target()]);
        }
        let services = self.all()?;
        stopping::wait(self.patience, || {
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
        let admission = stopping::admit(self.layout, folder)?;
        self.start_stopped()?;
        Ok(admission)
    }

    /// Start them in the version that the record names. While rollback is set up or that is undone, that is
    /// the one at the old paths.
    pub fn start_stopped(&self) -> Result<()> {
        let stopped = stopping::stopped(self.layout)?.unwrap_or_default();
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
        Ok(())
    }

    /// Whether the version `entry` works: its programs start, and every service of it runs, the
    /// model server with an answer. After a start it gets the time to come up, and has to stay.
    pub fn healthy(&self, entry: &Entry, started: bool) -> bool {
        stopping::healthy(self.patience, started, || self.look(entry))
    }

    /// The process of every service that should run, or what is wrong.
    fn look(&self, entry: &Entry) -> Result<Vec<u32>> {
        let expected = stopping::stopped(self.layout)?;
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
            if stopping::is_node(&service.args) {
                let args = crate::entries::resolve(self.layout, entry, &service.args);
                answers(&mut stopping::status_of_node(args))?;
            }
            processes.push(id);
        }
        for part in ["client", "node"] {
            if let Some(folder) = self.layout.part(entry, part) {
                answers(Command::new(folder.join("ragon")).arg("--version"))?;
            }
        }
        Ok(processes)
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

    fn part(&self, program: &Path) -> Option<Part> {
        if let Ok(path) = program.strip_prefix(&self.layout.generations) {
            let name = path.iter().nth(1)?.to_string_lossy().into_owned();
            return Some(Part { name, kept: true });
        }
        let mut old = self.layout.old.iter();
        let old = old.find(|old| program.starts_with(&old.path))?;
        let name = old.name.clone();
        Some(Part { name, kept: false })
    }
}

/// The process of a running service, from what `launchctl print` says about it.
fn process(text: &str) -> Option<u32> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix("pid = "))
        .and_then(|id| id.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Old;
    use std::cell::RefCell;

    const WEB_AGENT: &str = "gui/501/ai.dreamference.ragon-web";
    const AUTOMATIONS_AGENT: &str = "gui/501/ai.dreamference.ragon-automations";

    thread_local! {
        /// The agent that launchd runs, and its process.
        static AGENT: RefCell<(String, u32)> = RefCell::default();
    }

    fn launchctl(args: &[&str]) -> Result<String> {
        AGENT.with_borrow(|(agent, process)| match args {
            ["print", target] if target == agent => {
                Ok(format!("{agent} = {{\n\tpid = {process}\n}}"))
            }
            _ => Err("Bad request.\nCould not find service in domain for user gui: 501".into()),
        })
    }

    /// Tracker #1937: `ragon web` and the automations run in agents of the user. Nobody can close them, and
    /// launchd starts one that ends again, so the refusal names the command that stops the agent.
    #[test]
    fn a_running_agent_of_the_user_is_refused_with_the_command_that_stops_it() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().canonicalize().unwrap();
        let client = root.join("client");
        std::fs::create_dir(&client).unwrap();
        // It keeps its name: where one program is all of coreutils, the name says which.
        let program = client.join("sleep");
        let copied = Command::new("cp").arg("/bin/sleep").arg(&program).status();
        assert!(copied.unwrap().success());
        let layout = Layout {
            generations: root.join("generations"),
            state: root.join("state"),
            install_lock: root.join("lock"),
            reserve_bytes: 0,
            old: vec![Old {
                name: "client".into(),
                path: client,
            }],
        };
        let rescue = root.join("ragon-rescue");
        let services = Services {
            layout: &layout,
            entries: Entries {
                layout: &layout,
                rescue: &rescue,
                folders: &[],
            },
            tool: launchctl,
            session: Some(501),
            patience: Duration::from_secs(1),
        };
        let mut child = Command::new(&program).arg("600").spawn().unwrap();
        let refused = |agent: &str, process: u32| {
            AGENT.set((agent.into(), process));
            services.busy()
        };
        let (id, this) = (child.id(), std::process::id());
        let answers = [
            refused(WEB_AGENT, id),
            // What an agent started ends with it.
            refused(WEB_AGENT, this),
            refused(AUTOMATIONS_AGENT, id),
            refused("", 0),
        ];
        child.kill().unwrap();
        child.wait().unwrap();

        let [web, below, automations, person] = answers.map(Result::unwrap_err);
        for why in [&web, &below, &automations, &person] {
            assert!(why.contains(&format!("(process {id})")), "{why}");
            assert!(why.ends_with("Nothing was changed."), "{why}");
        }
        for why in [&web, &below] {
            assert!(why.contains("stop it with `ragon web stop`"), "{why}");
            assert!(why.contains("`ragon web start`"), "{why}");
            assert!(!why.contains("close it first"), "{why}");
        }
        let stop = format!("stop it with `launchctl bootout {AUTOMATIONS_AGENT}`");
        assert!(automations.contains(&stop), "{automations}");
        assert!(
            automations.contains("`ragon automations enable`"),
            "{automations}"
        );
        assert!(person.contains("close it first"), "{person}");
        refused(WEB_AGENT, id).unwrap();
    }
}
