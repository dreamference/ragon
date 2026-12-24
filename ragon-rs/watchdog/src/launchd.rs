//! launchd's system services on a Mac (spec W10, tracker #197): which of them are Ragon's own, what
//! state they are in, and their one restart. All five names are system services there, so the watchdog
//! restarts them itself, once per incident.
//!
//! A service of the account's own login session has the same name in another place: it is reported and
//! left alone.
//!
//! launchd starts a service that fails again and again, and never says that it gave up. One that has
//! not stayed up for [`GIVEN_UP`] is dead here.

use crate::local::{LOOK, RESCUE, RESTART, Tries, WEB_PORT, Web};
use crate::repair::{Turn, Unit};
use crate::service::Platform;
use crate::{RequestResult, SERVICES, Service, manifest};
use std::path::Path;
use std::time::{Duration, Instant};

const LAUNCHCTL: &str = "/bin/launchctl";
const DAEMONS: &str = "/Library/LaunchDaemons";
const AGENTS: &str = "Library/LaunchAgents";
/// Only root can change what is in here, so only from here is a service Ragon's own.
const PROGRAMS: &str = "/usr/local/lib/ragon";
/// `launchctl print` of a service that launchd does not have.
pub const NOT_LOADED: i32 = 113;

/// Longer than six of launchd's own tries, which come ten seconds apart.
const GIVEN_UP: Duration = Duration::from_secs(60);
/// A service that failed is well again once one process of it has lived this long.
const STEADY: Duration = Duration::from_secs(30);

/// The system's own commands and files. The tests have recorded ones.
pub trait System {
    fn run(&mut self, command: &[&str], limit: Duration) -> Option<(i32, String)>;
    /// Nobody but root can change this file or what leads to it.
    fn is_roots(&self, file: &Path) -> bool;
    fn exists(&self, file: &Path) -> bool;
}

/// A service as launchd has it loaded, which is what a restart would start.
#[derive(Debug, Default, PartialEq, Eq)]
struct Job {
    file: String,
    program: String,
    words: Vec<String>,
    state: String,
    pid: Option<u32>,
    runs: u64,
    /// It ended by itself without an error, or was asked to stop.
    stopped: bool,
}

impl Job {
    /// The first level of `launchctl print`: `<tab>key = value`, and the lines of `arguments`.
    fn read(text: &str) -> Self {
        let mut job = Self::default();
        let mut lines = text.lines();
        while let Some(line) = lines.next() {
            let Some((key, value)) = line
                .strip_prefix('\t')
                .filter(|line| !line.starts_with('\t'))
                .and_then(|line| line.split_once(" = "))
            else {
                continue;
            };
            match key {
                "path" => value.clone_into(&mut job.file),
                "program" => value.clone_into(&mut job.program),
                "state" => value.clone_into(&mut job.state),
                "pid" => job.pid = value.parse().ok(),
                "runs" => job.runs = value.parse().unwrap_or(0),
                "last exit code" => job.stopped = value == "0",
                "last terminating signal" => job.stopped = value.ends_with(": 15"),
                "arguments" => {
                    job.words = lines
                        .by_ref()
                        .map_while(|line| line.strip_prefix("\t\t"))
                        .map(str::to_owned)
                        .collect();
                }
                _ => {}
            }
        }
        job
    }

    /// The service's own command, behind the guard of update rollback or not.
    fn own(&self, service: Service) -> Option<&[String]> {
        let label = manifest::identity(Platform::MacOs, service).name;
        if self.words.first() != Some(&self.program) {
            return None;
        }
        let start = format!("--start={label}");
        let words = match self.words.as_slice() {
            [rescue, guard, dashes, own @ ..]
                if rescue == RESCUE && *guard == start && dashes == "--" =>
            {
                own
            }
            own => own,
        };
        let (binary, verb): (&str, &[&str]) = match service {
            Service::Web => ("ragon", &["web", "serve"]),
            Service::Chat => ("ragon", &["chat", "serve"]),
            Service::NodeMonitor => ("ragon-node-monitor", &["run"]),
            Service::Signal => ("ragon-signal", &["serve"]),
            // Nothing writes a service for the code index yet.
            Service::CodeIndex => return None,
        };
        let (program, options) = words.split_first()?;
        let is_own = *program == format!("{PROGRAMS}/{binary}")
            && options.len() >= verb.len()
            && options.iter().zip(verb).all(|(word, verb)| word == verb);
        is_own.then_some(words)
    }

    fn web_port(&self) -> Option<u16> {
        let words = self.own(Service::Web)?;
        match words.iter().position(|word| word == "--port") {
            Some(index) => words.get(index + 1)?.parse().ok(),
            None => Some(WEB_PORT),
        }
    }
}

/// How long a service has not stayed up.
#[derive(Default)]
struct Failing {
    since: Option<Instant>,
    /// The process that runs now, and since when.
    up: Option<(u32, Instant)>,
}

impl Failing {
    fn note(&mut self, pid: Option<u32>, now: Instant) -> Unit {
        match (pid, self.since) {
            (Some(_), None) => Unit::Passing,
            (Some(pid), Some(_)) => {
                let (_, up) = *self
                    .up
                    .insert(self.up.filter(|(old, _)| *old == pid).unwrap_or((pid, now)));
                if now.duration_since(up) >= STEADY {
                    *self = Self::default();
                    return Unit::Passing;
                }
                Unit::Starting
            }
            (None, _) => {
                self.up = None;
                let since = *self.since.get_or_insert(now);
                if now.duration_since(since) >= GIVEN_UP {
                    Unit::Dead
                } else {
                    Unit::Starting
                }
            }
        }
    }
}

#[derive(Default)]
struct Watched {
    failing: Failing,
    tries: Tries,
}

/// The five services, as launchd has them.
pub struct Services<S> {
    system: S,
    web: Web,
    watched: [Watched; SERVICES.len()],
}

impl<S: System> Services<S> {
    pub fn new(system: S) -> Self {
        Self {
            system,
            web: Web::default(),
            watched: Default::default(),
        }
    }

    fn watched(&mut self, service: Service) -> &mut Watched {
        &mut self.watched[service as usize]
    }

    pub fn unit(&mut self, home: &Path, service: Service, now: Instant) -> Unit {
        let (unit, port) = self.look(home, service, now);
        let unit = match (service, unit) {
            (Service::Web, Unit::Passing) => self.web.look(port),
            (Service::Web, _) => {
                self.web.forget();
                unit
            }
            _ => unit,
        };
        self.watched(service).tries.note(unit, now);
        unit
    }

    /// The service as launchd has it, and the port of the web server.
    fn look(&mut self, home: &Path, service: Service, now: Instant) -> (Unit, Option<u16>) {
        let label = manifest::identity(Platform::MacOs, service).name;
        let target = format!("system/{label}");
        let definition = format!("{label}.plist");
        let shown = self.system.run(&[LAUNCHCTL, "print", &target], LOOK);
        let unit = match shown {
            Some((0, text)) => {
                let job = Job::read(&text);
                match self.is_disabled(label) {
                    None => Unit::Unknown,
                    Some(true) => Unit::Off,
                    Some(false) => {
                        let file = Path::new(DAEMONS).join(definition);
                        let own = job.own(service).and_then(|words| words.first());
                        let is_own = Path::new(&job.file) == file
                            && own.is_some_and(|program| {
                                [&file, Path::new(program), Path::new(&job.program)]
                                    .iter()
                                    .all(|file| self.system.is_roots(file))
                            });
                        if is_own {
                            let unit = self.state(service, &job, now);
                            return (unit, job.web_port());
                        }
                        Unit::Unmanaged
                    }
                }
            }
            // Its owner took it out of launchd, or it was never there.
            Some((NOT_LOADED, _)) if self.system.exists(&home.join(AGENTS).join(definition)) => {
                Unit::Unmanaged
            }
            Some((NOT_LOADED, _)) => Unit::Off,
            _ => Unit::Unknown,
        };
        if unit != Unit::Unknown {
            self.watched(service).failing = Failing::default();
        }
        (unit, None)
    }

    /// `"<label>" => disabled`, or `=> true` before macOS 13.
    fn is_disabled(&mut self, label: &str) -> Option<bool> {
        let (_, text) = self
            .system
            .run(&[LAUNCHCTL, "print-disabled", "system"], LOOK)
            .filter(|(code, _)| *code == 0)?;
        let quoted = format!("\"{label}\"");
        let said = text
            .lines()
            .filter_map(|line| line.trim().split_once(" => "))
            .find(|(name, _)| *name == quoted);
        match said.map(|(_, state)| state) {
            None | Some("enabled" | "false") => Some(false),
            Some("disabled" | "true") => Some(true),
            Some(_) => None,
        }
    }

    fn state(&mut self, service: Service, job: &Job, now: Instant) -> Unit {
        let failing = &mut self.watched(service).failing;
        match job.state.as_str() {
            "running" if job.pid.is_some() => failing.note(job.pid, now),
            "running" | "spawning" | "spawn scheduled" => failing.note(None, now),
            // launchd leaves it: it ended well, was stopped, or waits to be asked for.
            "not running" if job.stopped || job.runs == 0 => {
                *failing = Failing::default();
                Unit::Off
            }
            "not running" => Unit::Dead,
            _ => Unit::Unknown,
        }
    }

    pub fn turn(&mut self, service: Service, now: Instant) -> Turn {
        self.watched(service).tries.turn(now)
    }

    /// `kickstart` waits until the service's own `ThrottleInterval` has passed: ten seconds for Ragon's.
    pub fn restart(&mut self, service: Service) -> RequestResult {
        let watched = self.watched(service);
        watched.tries.tried = true;
        // What comes up now is judged afresh.
        watched.failing = Failing::default();
        if service == Service::Web {
            self.web.forget();
        }
        let commands = manifest::restart_commands(Platform::MacOs, service);
        let done = commands.into_iter().flatten().all(|command| {
            let command: Vec<&str> = command.iter().map(String::as_str).collect();
            self.system
                .run(&command, RESTART)
                .is_some_and(|(code, _)| code == 0)
        });
        if done {
            RequestResult::Submitted
        } else {
            RequestResult::Failed
        }
    }
}

#[cfg(test)]
mod tests;
