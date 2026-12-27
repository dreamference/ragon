//! The five services of a Windows computer (spec W10, tracker #197): which of them are Ragon's own, what
//! state the service manager has them in, and their one restart. All five are services of the computer
//! there, so the watchdog restarts them itself, once per incident.
//!
//! The service manager starts a service again as its recovery settings say, and never says that it gave
//! up. One that has not stayed up for a minute is dead here.

use super::RESCUE;
use crate::local::{Failing, RESTART, Tries, WEB_PORT, Web};
use crate::repair::{Turn, Unit};
use crate::service::Platform;
use crate::{RequestResult, SERVICES, Service, manifest};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Stopped, and never started since the computer did.
const NEVER_STARTED: u32 = 1077;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Stopped,
    Starting,
    Stopping,
    Running,
    Paused,
}

/// A service as the service manager has it, which is what a restart would start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub command: String,
    /// It starts with the computer. One that does not was not switched on.
    pub automatic: bool,
    /// Its program runs no other service.
    pub alone: bool,
    pub state: State,
    /// Of the last end. Not zero: it did not stop, it failed or was ended.
    pub exit: u32,
    pub process: u32,
}

/// The service manager and the files. The tests have recorded ones.
pub trait System {
    /// `None` without an answer, and `Some(None)` for a service that does not exist.
    fn show(&mut self, name: &str) -> Option<Option<Shown>>;
    /// Stops the service, ends its program if it does not stop, and starts it, as far as [`replace`]
    /// lets it. `None`: it was no longer allowed.
    fn restart(
        &mut self,
        name: &str,
        limit: Duration,
        allowed: &mut dyn FnMut() -> bool,
    ) -> io::Result<Option<()>>;
    /// Only administrators can change this program or what leads to it.
    fn is_protected(&self, program: &Path) -> bool;
    /// `C:\Program Files`
    fn programs(&self) -> &str;
}

/// One restart as the service manager takes it, step by step.
pub trait Steps {
    /// Asks the service to stop and waits for that. False: it did not in time.
    fn stop(&mut self) -> io::Result<bool>;
    /// Ends its program and waits for that.
    fn end(&mut self) -> io::Result<()>;
    fn start(&mut self) -> io::Result<()>;
}

/// The wait for the stop is long enough for the owner to switch the watchdog off, or to make another node
/// the primary. So `allowed` is asked again after it, and a service is neither ended nor started without.
pub fn replace(
    steps: &mut impl Steps,
    allowed: &mut dyn FnMut() -> bool,
) -> io::Result<Option<()>> {
    if !steps.stop()? {
        if !allowed() {
            return Ok(None);
        }
        steps.end()?;
    }
    if !allowed() {
        return Ok(None);
    }
    steps.start().map(Some)
}

/// The words of a command line. `None` for one that Ragon does not write: an open quotation mark, or one
/// inside a word.
fn words(line: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut rest = line.trim_start();
    while !rest.is_empty() {
        let (word, after) = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"')?,
            None => rest.split_at(rest.find([' ', '\t']).unwrap_or(rest.len())),
        };
        if word.contains('"') || !(after.is_empty() || after.starts_with([' ', '\t'])) {
            return None;
        }
        words.push(word.to_owned());
        rest = after.trim_start();
    }
    Some(words)
}

/// Whether a service with this command line runs this very program, and not one whose path only begins
/// with it.
pub fn runs(line: &str, program: &str) -> bool {
    words(line).is_some_and(|words| {
        words
            .first()
            .is_some_and(|first| first.to_lowercase() == program.to_lowercase())
    })
}

/// The service's own command: the programs that it names, and its words behind the guard of update
/// rollback or without one.
fn own(service: Service, line: &str, programs: &str) -> Option<(Vec<PathBuf>, Vec<String>)> {
    let words = words(line)?;
    let name = manifest::identity(Platform::Windows, service).name;
    let rescue = format!(r"{programs}\{RESCUE}");
    let start = format!("--start={name}");
    let (mut files, words) = match words.as_slice() {
        [first, guard, dashes, own @ ..]
            if first.eq_ignore_ascii_case(&rescue) && *guard == start && dashes == "--" =>
        {
            (vec![rescue.into()], own)
        }
        own => (Vec::new(), own),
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
    let expected = format!(r"{programs}\Ragon\current\bin\{binary}.exe");
    let is_own = program.eq_ignore_ascii_case(&expected)
        && options.len() >= verb.len()
        && options.iter().zip(verb).all(|(word, verb)| word == verb);
    files.push(expected.into());
    is_own.then(|| (files, words.to_vec()))
}

fn web_port(words: &[String]) -> Option<u16> {
    match words.iter().position(|word| word == "--port") {
        Some(index) => words.get(index + 1)?.parse().ok(),
        None => Some(WEB_PORT),
    }
}

#[derive(Default)]
struct Watched {
    failing: Failing,
    tries: Tries,
}

/// The five services, as the service manager has them.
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

    pub fn unit(&mut self, service: Service, now: Instant) -> Unit {
        let (unit, port) = self.look(service, now);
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

    /// The service as the service manager has it, and the port of the web server.
    fn look(&mut self, service: Service, now: Instant) -> (Unit, Option<u16>) {
        let name = manifest::identity(Platform::Windows, service).name;
        let unit = match self.system.show(name) {
            None => return (Unit::Unknown, None),
            Some(None) => Unit::Off,
            Some(Some(shown)) if !shown.automatic => Unit::Off,
            Some(Some(shown)) => {
                let own = own(service, &shown.command, self.system.programs())
                    .filter(|_| shown.alone)
                    .filter(|(files, _)| files.iter().all(|file| self.system.is_protected(file)));
                if let Some((_, words)) = own {
                    let unit = self.state(service, &shown, now);
                    return (unit, web_port(&words));
                }
                Unit::Unmanaged
            }
        };
        self.watched(service).failing = Failing::default();
        (unit, None)
    }

    fn state(&mut self, service: Service, shown: &Shown, now: Instant) -> Unit {
        let failing = &mut self.watched(service).failing;
        match shown.state {
            State::Running => failing.note(Some(shown.process), now),
            State::Starting => failing.note(None, now),
            // Its owner stopped it, or it ended by itself without an error.
            State::Stopped if matches!(shown.exit, 0 | NEVER_STARTED) => {
                *failing = Failing::default();
                Unit::Off
            }
            State::Stopped => failing.note(None, now),
            State::Stopping => Unit::Starting,
            State::Paused => {
                *failing = Failing::default();
                Unit::Off
            }
        }
    }

    pub fn turn(&mut self, service: Service, now: Instant) -> Turn {
        self.watched(service).tries.turn(now)
    }

    /// `allowed`: whether the watchdog may still repair. It is asked again within the restart.
    pub fn restart(
        &mut self,
        service: Service,
        allowed: &mut dyn FnMut() -> bool,
    ) -> RequestResult {
        let watched = self.watched(service);
        let before = watched.tries.tried;
        watched.tries.tried = true;
        // What comes up now is judged afresh.
        watched.failing = Failing::default();
        if service == Service::Web {
            self.web.forget();
        }
        let name = manifest::identity(Platform::Windows, service).name;
        match self.system.restart(name, RESTART, allowed) {
            Ok(Some(())) => RequestResult::Submitted,
            Ok(None) => {
                self.watched(service).tries.tried = before;
                RequestResult::Refused
            }
            Err(_) => RequestResult::Failed,
        }
    }
}

#[cfg(test)]
mod tests;
