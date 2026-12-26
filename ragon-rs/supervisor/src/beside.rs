//! The services beside a Windows node's own (src/job_service.rs), through the service manager: which one is
//! this node's, and what the set-up, the start, each look, the stop and the uninstall do with it. The
//! service manager is a trait, so every state is tested on every system.
//!
//! | operation | none | own, plain or guarded | foreign or not readable |
//! |---|---|---|---|
//! | set-up | made, and guarded where the node is | left; guarded where the node is and it is not; made anew with another command line | refused, unchanged |
//! | start | refused | a worker that runs is stopped, then started | refused |
//! | look | ended | goes on; stopped when it must not run | the worker that this supervisor started is stopped; no other |
//! | stop | done | stopped | the worker that this supervisor started is stopped; no other |
//! | uninstall | done | stopped and removed | stays |
//!
//! A registration that changes ends no process. So [`Held`] keeps the process it saw under its own
//! registration: that one is this node's until it ends, whatever is registered by then. A stop goes to that process
//! alone. Recovery needs an identified recipient and the same open registration ([`stop_process`]).

use std::io;
use std::num::NonZeroU32;
use std::path::Path;
use std::time::Duration;

use crate::installed_node::{Registered, registered};
use crate::job_service::{Work, command_line, foreign, foreign_node, is_ours, missing, node_of};
use crate::start_guard;

/// How a service is registered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registration {
    pub line: String,
    pub account: String,
}

/// The service manager.
pub trait Manager {
    /// A handle that keeps this service registration open across polls.
    type Service: Opened;
    /// # Errors
    /// It could not be read.
    fn registration(&self, service: &str) -> io::Result<Option<Registration>>;
    /// The process of an active service, or zero when its status supplies no reliable PID.
    ///
    /// # Errors
    /// It could not be asked.
    fn process(&self, service: &str) -> io::Result<Option<u32>>;
    /// Creation time of the process, used to distinguish reuse of a PID.
    ///
    /// # Errors
    /// The process cannot be identified.
    fn created(&self, pid: u32) -> io::Result<u64>;
    /// End the observed process using a process handle, checking its creation time on that handle.
    ///
    /// # Errors
    /// Its identity changed, or it could not be stopped.
    fn stop_worker(&self, pid: u32, created: u64) -> io::Result<()>;
    /// # Errors
    /// It did not start.
    fn start(&self, service: &str) -> io::Result<()>;
    /// Opens it to be stopped, and to be started again; `Ok(None)` when it is not installed.
    ///
    /// # Errors
    /// One of the two is not allowed, or it could not be asked.
    fn open(&self, service: &str) -> io::Result<Option<Self::Service>>;
    /// Makes `beside`, with its rights, whole or not at all.
    ///
    /// # Errors
    /// It was not made.
    fn make(&self, beside: &Beside) -> io::Result<()>;
    /// Stops and removes it.
    ///
    /// # Errors
    /// It is still there.
    fn remove(&self, service: &str) -> io::Result<()>;
    /// Lets it start through the update record, as the node's own service does.
    ///
    /// # Errors
    /// It starts as before.
    fn guard(&self, service: &str) -> io::Result<()>;
}

/// A service's state and process, as the service manager says them.
#[derive(Clone, Debug)]
pub struct Query {
    /// `stopped`, `start_pending`, `stop_pending`, `running`, ...
    pub state: &'static str,
    pub pid: u32,
}

impl Query {
    /// The service manager supplies a reliable PID only in these four states.
    pub fn process(&self) -> Option<u32> {
        match self.state {
            "stopped" => None,
            "running" | "paused" | "pause_pending" | "continue_pending" => Some(self.pid),
            _ => Some(0),
        }
    }
}

/// One service, open: a registration that is made anew under the same name is another one.
pub trait Opened {
    /// The command line and account in one snapshot of this handle.
    ///
    /// # Errors
    /// The registration could not be read.
    fn registration(&self) -> io::Result<Registration>;
    /// # Errors
    /// It could not be asked.
    fn query(&self) -> io::Result<Query>;
    /// Sends one stop to whichever process the service has by then, and returns the status that the
    /// service manager hands back with it. `Ok(None)`: no process took it.
    ///
    /// # Errors
    /// It was not sent.
    fn stop(&self) -> io::Result<Option<Query>>;
    /// # Errors
    /// It did not start.
    fn start(&self) -> io::Result<()>;
    /// Waits between two looks.
    fn pause(&self) {
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// How often a stop looks: 25 s, in which the runner kills what runs and records it.
const LOOKS: u32 = 100;

/// Whom a stop ended ([`stop_process`]).
#[derive(Debug)]
pub enum Ended {
    /// The process it was meant for, or that one had already ended.
    Meant,
    /// A newer one, which was started again, or was not for that reason.
    Newer(u32, io::Result<()>),
    /// A known recipient still stopping. A later poll can attempt recovery on the held handle.
    Stopping(u32, Registration),
    /// It is not known which; nothing was started.
    Unknown,
}

fn read_registration(service: &dyn Opened) -> io::Result<Registration> {
    service.registration().map_err(|e| io::Error::new(e.kind(), format!("service registration is not known: {e}")))
}

/// A held handle pins the service object; its command line and account can still be edited.
fn restart(service: &dyn Opened, expected: &Registration, prepare: &dyn Fn() -> io::Result<()>) -> io::Result<()> {
    let registered = || {
        if &read_registration(service)? != expected { return Err(io::Error::other("service registration changed")); }
        Ok(())
    };
    registered()?;
    prepare()?;
    registered()?;
    service.start()
}

/// Stops the process `pid` of `service`.
///
/// Windows sends a stop to a service, not to a process, so another one can take the place of `pid`
/// after the last look. The rule: send it only while the service runs `pid`, then believe only the
/// process in a reliable state returned with the stop. An unknown recipient cannot authorize recovery.
///
/// # Errors
/// `pid` may still run. `WouldBlock`: the service's process is not known, and nothing was sent.
pub fn stop_process(service: &dyn Opened, pid: NonZeroU32, prepare: &dyn Fn() -> io::Result<()>) -> io::Result<Ended> {
    stop_checked(service, pid, prepare, &|_| Ok(()))
}

fn stop_checked(service: &dyn Opened, pid: NonZeroU32, prepare: &dyn Fn() -> io::Result<()>, own: &dyn Fn(&Registration) -> io::Result<()>) -> io::Result<Ended> {
    let pid = pid.get();
    // The process that took the stop, once it is sent; zero when none was named.
    let mut took = None;
    // The snapshot used to authorize recovery must itself belong to this node.
    let checked = || {
        let registration = read_registration(service)?;
        own(&registration)?;
        Ok(registration)
    };
    let registration = checked();
    let pending = |newer, registration: io::Result<Registration>| match registration {
        Ok(expected) => Ended::Stopping(newer, expected),
        Err(e) => Ended::Newer(newer, Err(e)),
    };
    for _ in 0..LOOKS {
        let now = match (service.query(), took) {
            (Err(_), Some(newer)) if newer != 0 && newer != pid => return Ok(pending(newer, registration)),
            (Err(e), Some(0)) => return Err(io::Error::new(e.kind(), format!("it is not known which worker the stop reached; none was started: {e}"))),
            (now, _) => now?,
        };
        match (took, now.process()) {
            (None, Some(0)) if now.state != "stop_pending" => return Err(waits("service process is pending".into())),
            (None, Some(process)) if process == pid => {
                checked()?;
                took = service.stop()?.map(|status| status.process().unwrap_or_default());
            }
            (_, Some(0)) => {}
            // It still runs.
            (Some(taker), Some(process)) if process == taker || process == pid => {}
            (None, _) => return Ok(Ended::Meant),
            (Some(0), _) => return Ok(Ended::Unknown),
            (Some(taker), _) if taker == pid => return Ok(Ended::Meant),
            (Some(newer), None) => {
                return Ok(Ended::Newer(newer, registration.and_then(|expected| restart(service, &expected, prepare))));
            }
            // Somebody else started the service again.
            (Some(newer), Some(_)) => return Ok(Ended::Newer(newer, Ok(()))),
        }
        service.pause();
    }
    match took {
        Some(newer) if newer != 0 && newer != pid => Ok(pending(newer, registration)),
        Some(0) => Err(io::Error::new(io::ErrorKind::TimedOut, "it is not known which worker the stop reached; none was started")),
        _ => Err(io::Error::new(io::ErrorKind::TimedOut, "the service did not stop in time")),
    }
}

/// A service to make.
pub struct Beside<'a> {
    pub work: Work,
    pub name: String,
    pub line: String,
    /// The node's service, and the account that runs it.
    pub node: &'a str,
    pub node_account: &'a str,
    pub jobs_dir: &'a Path,
}

/// What is registered for this node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Own {
    /// Its command line, without a guard.
    pub line: String,
    pub guarded: bool,
}

/// What [`ensure`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Done {
    /// It is there, or this node has no such work.
    Nothing,
    Made,
    /// It was there and now starts through the update record.
    Guarded,
}

/// The service that does `work` for `service`, a node service that runs `program`; `Ok(None)` when there
/// is none.
///
/// # Errors
/// `AlreadyExists`: a service of that name is not ours ([`is_ours`]). Else it could not be read.
pub fn installed(manager: &impl Manager, rescue: &str, work: Work, service: &str, program: &str) -> io::Result<Option<Own>> {
    let name = work.name(service);
    let Some(found) = manager.registration(&name)? else { return Ok(None) };
    if !is_ours(work, service, program, rescue, &found.line, &found.account) {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, foreign(work, service)));
    }
    let start = start_guard::read(rescue, &name, &found.line);
    Ok(Some(Own { line: start.own.to_string(), guarded: start.guarded }))
}

/// Makes the service that does `work` for the installed node service `service`, or sets one right that starts
/// something else. On a node whose starts ask the update record, so does this one: without that it would
/// start the version of the day of the set-up, and no update would run. `own_program` is the file name of
/// the program that asks.
///
/// # Errors
/// It could not be made; needs an administrator. None is left behind half made. `AlreadyExists`:
/// another program's service has the name, or that of the node, and nothing was changed.
pub fn ensure(manager: &impl Manager, rescue: &str, own_program: &str, work: Work, service: &str) -> io::Result<Done> {
    let Some(node) = manager.registration(service)? else { return Ok(Done::Nothing) };
    let start = start_guard::read(rescue, service, &node.line);
    let Some((exe, jobs_dir)) = node_of(start.own) else { return Ok(Done::Nothing) };
    if registered(service, own_program, rescue, Some(&node.line), Some(&node.account)) == Registered::Foreign {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, foreign_node(service)));
    }
    let wanted = Beside {
        work,
        name: work.name(service),
        line: command_line(work, service, &exe, &jobs_dir),
        node: service,
        node_account: &node.account,
        jobs_dir: &jobs_dir,
    };
    let there = installed(manager, rescue, work, service, &exe.display().to_string())?;
    let done = match &there {
        Some(own) if own.line.to_lowercase() == wanted.line.to_lowercase() => {
            if own.guarded || !start.guarded {
                return Ok(Done::Nothing);
            }
            Done::Guarded
        }
        _ => Done::Made,
    };
    if done == Done::Made {
        if there.is_some() {
            manager.remove(&wanted.name)?;
        }
        manager.make(&wanted)?;
    }
    if start.guarded
        && let Err(e) = manager.guard(&wanted.name)
    {
        if done == Done::Made {
            let _ = manager.remove(&wanted.name);
        }
        return Err(io::Error::new(e.kind(), format!("it cannot start through the update record: {e}")));
    }
    Ok(done)
}

/// A worker that runs in a service beside the node's, held by the node's supervisor.
pub struct Held<H> {
    work: Work,
    service: String,
    program: String,
    rescue: String,
    /// The PID observed under this node's registration, or zero while an active or newly
    /// started worker still has no verified PID.
    seen: Option<u32>,
    created: Option<u64>,
    /// The original handle keeps Windows from deleting and reusing the service name.
    again: Option<Recovery<H>>,
}

struct Recovery<H> {
    service: H,
    recipient: u32,
    registration: Registration,
}

/// Something an administrator has to change: held with its reason and tried again, no crash.
pub fn waits(why: String) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, why)
}

/// Whether an answer of [`Held::own`] says that no service of this node is registered.
fn not_ours(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::AlreadyExists)
}

impl<H: Opened> Held<H> {
    /// `program`: what the node service `service` runs, without a guard.
    pub fn new(work: Work, service: &str, program: String, rescue: String) -> Self {
        Held { work, service: service.to_string(), program, rescue, seen: None, created: None, again: None }
    }

    fn name(&self) -> String {
        self.work.name(&self.service)
    }

    /// Whether the service is there and this node's.
    ///
    /// # Errors
    /// `WouldBlock` (there is none) and `AlreadyExists` (foreign) with the reason; else it could not be read.
    fn own(&self, manager: &impl Manager) -> io::Result<()> {
        match installed(manager, &self.rescue, self.work, &self.service, &self.program)? {
            Some(_) => Ok(()),
            None => Err(waits(missing(self.work, &self.service))),
        }
    }

    fn check_registration(&self, registration: &Registration) -> io::Result<()> {
        if is_ours(self.work, &self.service, &self.program, &self.rescue, &registration.line, &registration.account) {
            Ok(())
        } else {
            Err(io::Error::new(io::ErrorKind::AlreadyExists, foreign(self.work, &self.service)))
        }
    }

    /// Record the PID only after checking the registration for the observation. A pending
    /// status supplies no identity and cannot replace a known PID.
    fn observe(&mut self, manager: &impl Manager) -> io::Result<Option<u32>> {
        self.own(manager)?;
        let now = manager.process(&self.name())?;
        if (now != self.seen || self.created.is_none()) && now.is_some_and(|pid| pid != 0) {
            let created = manager.created(now.unwrap_or_default()).ok();
            self.own(manager)?;
            if manager.process(&self.name())? != now {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "worker changed during observation"));
            }
            self.created = created;
        }
        if let (Some(old), Some(new)) = (self.seen, now)
            && old != 0 && new != 0 && old != new
        {
            self.seen = None;
            self.created = None;
            return Err(io::Error::new(io::ErrorKind::Interrupted, format!("{} changed process", self.name())));
        }
        if now != Some(0) || self.seen.is_none() {
            self.seen = now;
        }
        Ok(now)
    }

    /// Starts the newer worker again that a stop reached, once it has stopped. Tried once, and said.
    fn start_owed(&mut self, manager: &impl Manager, prepare: &dyn Fn() -> io::Result<()>) -> io::Result<()> {
        let Some(pending) = &self.again else { return Ok(()) };
        if let Err(e) = self.own(manager) {
            self.again = None;
            return Err(io::Error::new(e.kind(), format!("service registration cannot authorize recovery: {e}")));
        }
        match pending.service.query()?.process() {
            Some(pid) if pid == 0 || pid == pending.recipient => {
                return Err(io::Error::new(io::ErrorKind::Interrupted, format!("{}: a newer worker still stops", self.name())));
            }
            Some(_) => {
                self.again = None;
                return Ok(());
            }
            None => {}
        }
        let said = match restart(&pending.service, &pending.registration, prepare) {
            Ok(()) => "the newer worker that a stop reached was started again".to_string(),
            Err(e) => format!("the newer worker that a stop reached did not start again: {e}"),
        };
        self.again = None;
        Err(io::Error::new(io::ErrorKind::Interrupted, format!("{}: {said}", self.name())))
    }

    fn stop_original(&mut self, manager: &impl Manager, pid: u32) -> io::Result<bool> {
        let name = self.name();
        let created = self.created.ok_or_else(|| waits(format!("{name}: worker creation time unknown; process left alone")))?;
        if let Err(e) = manager.stop_worker(pid, created) {
            if e.kind() == io::ErrorKind::NotFound {
                self.seen = None;
                return Err(waits(format!("{name}: {e}")));
            }
            return Err(e);
        }
        self.seen = None;
        Ok(true)
    }

    /// Keep the observation on errors so the next poll can retry. A pending start is
    /// neither permission to stop another process nor proof that the worker is gone.
    fn stop_seen(&mut self, manager: &impl Manager<Service = H>, recover: &dyn Fn() -> io::Result<()>) -> io::Result<bool> {
        let Some(seen) = self.seen else { return Ok(false) };
        let name = self.name();
        if let Some(pid) = NonZeroU32::new(seen) {
            if self.own(manager).is_err() {
                return self.stop_original(manager, seen);
            }
            let Some(service) = manager.open(&name)? else {
                self.seen = None;
                return Ok(true);
            };
            let ended = match stop_checked(&service, pid, recover, &|found| self.check_registration(found)) {
                Err(_) if service.registration().and_then(|found| self.check_registration(&found)).is_err() => {
                    return self.stop_original(manager, seen);
                }
                result => result?,
            };
            // The worker is gone. What else the stop did is said, never taken for its end alone.
            self.seen = None;
            let said = match ended {
                Ended::Meant => return Ok(true),
                Ended::Newer(newer, Ok(())) => format!("the stop reached a newer worker (process {newer}), which was started again"),
                Ended::Newer(newer, Err(e)) => format!("the stop reached a newer worker (process {newer}), which did not start again: {e}"),
                Ended::Stopping(newer, registration) => {
                    self.again = Some(Recovery { service, recipient: newer, registration });
                    format!("the stop reached a newer worker (process {newer}), which has not been restarted; recovery requires a later poll")
                }
                Ended::Unknown => "it is not known which worker the stop reached; none was started".into(),
            };
            return Err(io::Error::new(io::ErrorKind::Interrupted, format!("{name}: {said}")));
        } else if manager.process(&name)?.is_some() {
            return Err(waits(format!("{name} has no identified process yet")));
        }
        self.seen = None;
        Ok(true)
    }

    /// Starts the worker anew. `prepare` runs when nothing runs any more, and may refuse the start.
    ///
    /// # Errors
    /// `WouldBlock` and `AlreadyExists`: there is no service of this node to start, or `prepare` waits. Else it did not start.
    pub fn start(&mut self, manager: &impl Manager<Service = H>, recover: &dyn Fn() -> io::Result<()>, prepare: impl FnOnce() -> io::Result<()>) -> io::Result<u32> {
        self.start_owed(manager, recover)?;
        let observed = self.observe(manager);
        self.stop_seen(manager, recover)?;
        observed?;
        let name = self.name();
        if manager.process(&name)?.is_some() {
            return Err(waits(format!("{name} is still occupied")));
        }
        let service = manager.open(&name)?.ok_or_else(|| waits(missing(self.work, &self.service)))?;
        self.check_registration(&service.registration()?)?;
        prepare()?;
        self.check_registration(&service.registration()?)?;
        service.start()?;
        // It may be running even if the first observation fails.
        self.created = None;
        self.seen = Some(0);
        Ok(self.observe(manager)?.unwrap_or_default())
    }

    /// Whether the worker still runs; one that `must_stop` is stopped.
    ///
    /// # Errors
    /// It is not known, or it did not stop: it may run, so ask again.
    pub fn runs(&mut self, manager: &impl Manager<Service = H>, recover: &dyn Fn() -> io::Result<()>, must_stop: bool) -> io::Result<bool> {
        self.start_owed(manager, recover)?;
        match self.observe(manager) {
            Ok(now) if !must_stop => Ok(now.is_some()),
            Ok(_) => self.stop_seen(manager, recover).map(|_| false),
            Err(e) if not_ours(&e) => self.stop_seen(manager, recover).map(|_| false),
            Err(_) if self.stop_seen(manager, recover)? => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Ends the worker.
    ///
    /// # Errors
    /// It may still run.
    pub fn stop(&mut self, manager: &impl Manager<Service = H>, recover: &dyn Fn() -> io::Result<()>) -> io::Result<()> {
        self.runs(manager, recover, true).map(|_| ())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::{Cell as Flag, RefCell};
    use std::collections::BTreeMap;

    use super::*;

    pub const RESCUE: &str = r"C:\Program Files\Ragon-Generations\ragon-rescue.exe";
    pub const PROGRAM: &str = r"C:\Program Files\Ragon\current\bin\ragon.exe";
    const JOBS: &str = r"C:\ProgramData\Ragon\jobs";

    /// A service manager without Windows. A changed registration ends no process, as there.
    #[derive(Clone, Default)]
    pub struct Stand(std::rc::Rc<StandState>);

    impl std::ops::Deref for Stand {
        type Target = StandState;
        fn deref(&self) -> &StandState { &self.0 }
    }

    #[derive(Default)]
    pub struct StandState {
        pub services: RefCell<BTreeMap<String, Registration>>,
        /// The running services with their processes.
        pub running: RefCell<BTreeMap<String, u32>>,
        /// What was changed, in order.
        pub did: RefCell<Vec<String>>,
        pub unreadable: Flag<bool>,
        pub no_guard: Flag<bool>,
        pub no_stop: Flag<bool>,
        /// Another process takes the place of the worker: before the stop looks, or after its last
        /// look and before the control.
        pub replace_on_stop: Flag<bool>,
        pub replace_at_control: Flag<bool>,
        /// The service manager names no process with the stop.
        pub unnamed: Flag<bool>,
        pub pending_reply: Flag<Option<u32>>,
        pub no_start: Flag<bool>,
        /// Services that are still starting: their process is not known.
        pub starting: Flag<bool>,
        pub epoch: Flag<u64>,
        pub unknown_birth: Flag<bool>,
        last: Flag<u32>,
    }

    impl Stand {
        fn did(&self, what: &str, service: &str) {
            self.did.borrow_mut().push(format!("{what} {service}"));
        }

        pub fn take(&self) -> Vec<String> {
            self.did.take()
        }

        pub fn put(&self, service: &str, line: &str, account: &str) {
            self.services.borrow_mut().insert(service.into(), Registration { line: line.into(), account: account.into() });
        }

        /// Something runs under that name.
        pub fn run(&self, service: &str) -> u32 {
            self.last.set(self.last.get() + 100);
            self.running.borrow_mut().insert(service.into(), self.last.get());
            self.last.get()
        }
    }

    /// Only what Windows does: a stop goes to whatever process the service has by then.
    pub struct Open(Stand, String);

    impl Opened for Open {
        fn registration(&self) -> io::Result<Registration> {
            self.0.registration(&self.1)?.ok_or_else(|| io::Error::other("service registration is missing"))
        }
        fn query(&self) -> io::Result<Query> {
            Ok(match self.0.running.borrow().get(&self.1) {
                None => Query { state: "stopped", pid: 0 },
                Some(_) if self.0.starting.get() => Query { state: "start_pending", pid: 0 },
                Some(pid) => Query { state: "running", pid: *pid },
            })
        }
        fn stop(&self) -> io::Result<Option<Query>> {
            let Open(stand, service) = self;
            if stand.replace_at_control.replace(false) {
                stand.run(service);
            }
            let Some(pid) = stand.running.borrow().get(service).copied() else { return Ok(None) };
            stand.did("stop", service);
            if !stand.no_stop.get() {
                stand.running.borrow_mut().remove(service);
            }
            let answer = if stand.unnamed.get() {
                Query { state: "stopped", pid: 0 }
            } else if let Some(pid) = stand.pending_reply.get() {
                Query { state: "stop_pending", pid }
            } else {
                Query { state: "running", pid }
            };
            Ok(Some(answer))
        }
        fn start(&self) -> io::Result<()> {
            self.0.start(&self.1)
        }
        fn pause(&self) {}
    }

    impl Manager for Stand {
        type Service = Open;

        fn registration(&self, service: &str) -> io::Result<Option<Registration>> {
            if self.unreadable.get() {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "unreadable"));
            }
            Ok(self.services.borrow().get(service).cloned())
        }
        fn process(&self, service: &str) -> io::Result<Option<u32>> {
            Ok(self.running.borrow().get(service).map(|process| if self.starting.get() { 0 } else { *process }))
        }
        fn created(&self, pid: u32) -> io::Result<u64> {
            if self.unknown_birth.get() { return Err(io::Error::other("creation time unavailable")); }
            Ok(u64::from(pid) + self.epoch.get())
        }
        fn stop_worker(&self, pid: u32, created: u64) -> io::Result<()> {
            let name = self.running.borrow().iter().find(|(_, value)| **value == pid).map(|(name, _)| name.clone());
            let Some(name) = name else { return Err(io::Error::new(io::ErrorKind::NotFound, "observed worker PID has gone; other processes left alone")) };
            if self.created(pid)? != created {
                return Err(io::Error::new(io::ErrorKind::NotFound, "worker creation time changed; process left alone"));
            }
            if self.no_stop.get() { return Err(io::Error::other("process did not stop")); }
            self.did("end process", &name);
            self.running.borrow_mut().remove(&name);
            Ok(())
        }
        fn start(&self, service: &str) -> io::Result<()> {
            self.did("start", service);
            if self.no_start.get() {
                return Err(io::Error::other("it is disabled"));
            }
            self.run(service);
            Ok(())
        }
        fn open(&self, service: &str) -> io::Result<Option<Self::Service>> {
            if self.replace_on_stop.replace(false) {
                self.run(service);
            }
            Ok(Some(Open(self.clone(), service.to_string())))
        }
        fn make(&self, beside: &Beside) -> io::Result<()> {
            self.did("make", &beside.name);
            self.put(&beside.name, &beside.line, &format!(r"NT SERVICE\{}", beside.name));
            Ok(())
        }
        fn remove(&self, service: &str) -> io::Result<()> {
            self.did("remove", service);
            self.running.borrow_mut().remove(service);
            self.services.borrow_mut().remove(service);
            Ok(())
        }
        fn guard(&self, service: &str) -> io::Result<()> {
            self.did("guard", service);
            if self.no_guard.get() {
                return Err(io::Error::other("an update is unfinished"));
            }
            let mut services = self.services.borrow_mut();
            let line = &mut services.get_mut(service).unwrap().line;
            *line = format!("{}{line}", start_guard::before(RESCUE, service));
            Ok(())
        }
    }

    /// How a service is registered in a cell of the table.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum State {
        None,
        Plain,
        Guarded,
        Foreign,
    }
    use State::{Foreign, Guarded, None as Absent, Plain};

    fn own_line(work: Work) -> String {
        command_line(work, "ragon-node", Path::new(PROGRAM), Path::new(JOBS))
    }

    pub fn set(stand: &Stand, work: Work, state: State) {
        let name = work.name("ragon-node");
        let line = match state {
            Absent => {
                stand.services.borrow_mut().remove(&name);
                return;
            }
            Plain => own_line(work),
            Guarded => format!("{}{}", start_guard::before(RESCUE, &name), own_line(work)),
            Foreign => r"C:\other\svc.exe".into(),
        };
        stand.put(&name, &line, &format!(r"NT SERVICE\{name}"));
    }

    pub fn state(stand: &Stand, work: Work) -> State {
        let name = work.name("ragon-node");
        let Some(found) = stand.services.borrow().get(&name).cloned() else { return Absent };
        if found.line == own_line(work) {
            Plain
        } else if found.line == format!("{}{}", start_guard::before(RESCUE, &name), own_line(work)) {
            Guarded
        } else {
            Foreign
        }
    }

    /// A machine whose node service is `node`.
    fn machine(node: State) -> Stand {
        let stand = Stand::default();
        let words = [PROGRAM, "server", "run", "--service", "--name", "ragon-node", "--state-dir", r"C:\ProgramData\Ragon", "--jobs-dir", JOBS];
        let own = crate::cli::windows_command_line(&words.map(String::from));
        match node {
            Absent => return stand,
            Plain => stand.put("ragon-node", &own, r"NT SERVICE\ragon-node"),
            Guarded => stand.put("ragon-node", &format!("{}{own}", start_guard::before(RESCUE, "ragon-node")), r"NT SERVICE\ragon-node"),
            Foreign => stand.put("ragon-node", &own.replace("--name ragon-node", "--name other"), "LocalSystem"),
        }
        stand
    }

    pub fn held(work: Work) -> Held<Open> {
        Held::new(work, "ragon-node", PROGRAM.into(), RESCUE.into())
    }

    /// The node, what is there, the answer, what is there then, what was done.
    type Cell<'a> = (State, State, Result<Done, ()>, State, &'a [&'a str]);

    const WORKS: [Work; 2] = [Work::Jobs, Work::Night];

    #[test]
    fn the_set_up_makes_the_service_and_guards_it_where_the_node_is_guarded() {
        let cells: [Cell<'_>; 14] = [
            (Absent, Absent, Ok(Done::Nothing), Absent, &[]),
            (Absent, Plain, Ok(Done::Nothing), Plain, &[]),
            (Plain, Absent, Ok(Done::Made), Plain, &["make"]),
            (Plain, Plain, Ok(Done::Nothing), Plain, &[]),
            // The set-up of update rollback was undone in part: `ragon-rescue` starts it still.
            (Plain, Guarded, Ok(Done::Nothing), Guarded, &[]),
            (Plain, Foreign, Err(()), Foreign, &[]),
            (Guarded, Absent, Ok(Done::Made), Guarded, &["make", "guard"]),
            (Guarded, Plain, Ok(Done::Guarded), Guarded, &["guard"]),
            (Guarded, Guarded, Ok(Done::Nothing), Guarded, &[]),
            (Guarded, Foreign, Err(()), Foreign, &[]),
            (Foreign, Absent, Err(()), Absent, &[]),
            (Foreign, Plain, Err(()), Plain, &[]),
            (Foreign, Guarded, Err(()), Guarded, &[]),
            (Foreign, Foreign, Err(()), Foreign, &[]),
        ];
        for work in WORKS {
            for (node, before, result, after, did) in &cells {
                let stand = machine(*node);
                set(&stand, work, *before);
                let cell = format!("{work:?}: node {node:?}, service {before:?}");
                let done = ensure(&stand, RESCUE, "ragon.exe", work, "ragon-node");
                match (&done, result) {
                    (Ok(done), Ok(wanted)) => assert_eq!(done, wanted, "{cell}"),
                    (Err(e), Err(())) => assert_eq!(e.kind(), io::ErrorKind::AlreadyExists, "{cell}"),
                    _ => panic!("{cell}: {done:?}"),
                }
                let name = work.name("ragon-node");
                assert_eq!(stand.take(), did.iter().map(|what| format!("{what} {name}")).collect::<Vec<_>>(), "{cell}");
                assert_eq!(state(&stand, work), *after, "{cell}");
            }
        }
    }

    #[test]
    fn the_set_up_replaces_an_own_service_that_starts_something_else() {
        for (node, after, did) in [(Plain, Plain, vec!["remove", "make"]), (Guarded, Guarded, vec!["remove", "make", "guard"])] {
            let stand = machine(node);
            let name = Work::Night.name("ragon-node");
            let line = command_line(Work::Night, "ragon-node", Path::new(PROGRAM), Path::new(r"D:\old jobs"));
            let line = if node == Guarded { format!("{}{line}", start_guard::before(RESCUE, &name)) } else { line };
            stand.put(&name, &line, &format!(r"NT SERVICE\{name}"));
            assert_eq!(ensure(&stand, RESCUE, "ragon.exe", Work::Night, "ragon-node").unwrap(), Done::Made);
            assert_eq!(state(&stand, Work::Night), after);
            assert_eq!(stand.take(), did.iter().map(|what| format!("{what} {name}")).collect::<Vec<_>>());
        }
    }

    /// Left without a guard, it would start one version for ever and stop every later update.
    #[test]
    fn a_service_that_gets_no_guard_is_not_left_behind() {
        for (before, after) in [(Absent, Absent), (Plain, Plain)] {
            let stand = machine(Guarded);
            set(&stand, Work::Night, before);
            stand.no_guard.set(true);
            let why = ensure(&stand, RESCUE, "ragon.exe", Work::Night, "ragon-node").unwrap_err().to_string();
            assert_eq!(why, "it cannot start through the update record: an update is unfinished");
            assert_eq!(state(&stand, Work::Night), after);
        }
    }

    #[test]
    fn the_set_up_changes_nothing_that_it_cannot_read() {
        let stand = machine(Plain);
        stand.unreadable.set(true);
        assert_eq!(ensure(&stand, RESCUE, "ragon.exe", Work::Night, "ragon-node").unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert!(stand.take().is_empty());
    }

    #[test]
    fn a_start_is_only_of_this_nodes_service_and_always_anew() {
        for work in WORKS {
            let name = work.name("ragon-node");
            for (state, runs, wanted) in [
                (Absent, false, Err(io::ErrorKind::WouldBlock)),
                (Plain, false, Ok(vec!["start"])),
                (Plain, true, Ok(vec!["stop", "start"])),
                (Guarded, false, Ok(vec!["start"])),
                (Guarded, true, Ok(vec!["stop", "start"])),
                (Foreign, false, Err(io::ErrorKind::AlreadyExists)),
                (Foreign, true, Err(io::ErrorKind::AlreadyExists)),
            ] {
                let stand = machine(Plain);
                set(&stand, work, state);
                if runs {
                    stand.run(&name);
                }
                let mut prepared = false;
                let started = held(work).start(&stand, &|| Ok(()), || {
                    prepared = true;
                    Ok(())
                });
                let cell = format!("{work:?}: {state:?}, runs: {runs}");
                let did = stand.take();
                match wanted {
                    Ok(wanted) => {
                        assert!(started.is_ok() && prepared, "{cell}: {started:?}");
                        assert_eq!(did, wanted.iter().map(|what| format!("{what} {name}")).collect::<Vec<_>>(), "{cell}");
                    }
                    Err(kind) => {
                        assert_eq!(started.unwrap_err().kind(), kind, "{cell}");
                        assert!(did.is_empty() && !prepared, "{cell}: {did:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_look_sees_this_nodes_worker_and_stops_it_when_it_must_not_run() {
        for work in WORKS {
            let name = work.name("ragon-node");
            for state in [Plain, Guarded] {
                for (runs, must_stop, goes_on, did) in
                    [(false, false, false, 0), (false, true, false, 0), (true, false, true, 0), (true, true, false, 1)]
                {
                    let stand = machine(Plain);
                    set(&stand, work, state);
                    if runs {
                        stand.run(&name);
                    }
                    let cell = format!("{work:?}: {state:?}, runs: {runs}, must stop: {must_stop}");
                    assert_eq!(held(work).runs(&stand, &|| Ok(()), must_stop).unwrap(), goes_on, "{cell}");
                    assert_eq!(stand.take().len(), did, "{cell}");
                    assert_eq!(stand.running.borrow().contains_key(&name), goes_on, "{cell}");
                }
            }
            // Another program's service, and none: nothing of this node runs, and nothing is touched.
            for (state, runs) in [(Absent, false), (Foreign, false), (Foreign, true)] {
                for must_stop in [false, true] {
                    let stand = machine(Plain);
                    set(&stand, work, state);
                    if runs {
                        stand.run(&name);
                    }
                    assert!(!held(work).runs(&stand, &|| Ok(()), must_stop).unwrap(), "{state:?}");
                    assert!(stand.take().is_empty(), "{state:?}");
                }
            }
        }
    }

    #[test]
    fn a_stop_ends_this_nodes_worker_and_no_other() {
        for work in WORKS {
            let name = work.name("ragon-node");
            for (state, runs, stops) in [
                (Absent, false, false),
                (Plain, false, false),
                (Plain, true, true),
                (Guarded, false, false),
                (Guarded, true, true),
                (Foreign, false, false),
                (Foreign, true, false),
            ] {
                let stand = machine(Plain);
                set(&stand, work, state);
                if runs {
                    stand.run(&name);
                }
                held(work).stop(&stand, &|| Ok(())).unwrap();
                assert_eq!(stand.take().len(), usize::from(stops), "{work:?}: {state:?}, runs: {runs}");
                assert_eq!(stand.running.borrow().contains_key(&name), runs && !stops, "{work:?}: {state:?}, runs: {runs}");
            }
        }
    }

    type End = fn(&mut Held<Open>, &Stand) -> io::Result<bool>;
    /// Each way in which a supervisor finds that its worker must end.
    const ENDS: [(&str, End); 3] = [
        ("start", |held, stand| held.start(stand, &|| Ok(()), || Ok(())).map(|_| true).or_else(|e| if not_ours(&e) { Ok(false) } else { Err(e) })),
        ("look", |held, stand| held.runs(stand, &|| Ok(()), false)),
        ("stop", |held, stand| held.stop(stand, &|| Ok(())).map(|()| false)),
    ];

    /// A registration that another program changes ends no process: the worker of this node goes on.
    #[test]
    fn a_worker_that_this_node_started_ends_when_its_registration_becomes_anothers() {
        for (what, end) in ENDS {
            for looked in [false, true] {
                let stand = machine(Plain);
                set(&stand, Work::Night, Guarded);
                let mut held = held(Work::Night);
                // Identify the worker either at start or on the owned poll that follows.
                stand.starting.set(looked);
                held.start(&stand, &|| Ok(()), || Ok(())).unwrap();
                stand.starting.set(false);
                if looked {
                    assert!(held.runs(&stand, &|| Ok(()), false).unwrap());
                }
                stand.take();
                set(&stand, Work::Night, Foreign);
                assert!(!end(&mut held, &stand).unwrap(), "{what}");
                assert_eq!(stand.take(), ["end process ragon-node-night"], "{what}, looked: {looked}");
                // What runs there later is the other program's.
                stand.run("ragon-node-night");
                assert!(!end(&mut held, &stand).unwrap(), "{what}");
                assert!(stand.take().is_empty(), "{what}");
            }
        }
    }

    #[test]
    fn foreign_and_unreadable_registrations_only_allow_the_observed_process_to_end() {
        for work in WORKS {
            for unreadable in [false, true] {
                for reused in [false, true] {
                    let stand = machine(Plain);
                    let name = work.name("ragon-node");
                    set(&stand, work, Guarded);
                    let mut worker = held(work);
                    worker.start(&stand, &|| Ok(()), || Ok(())).unwrap();
                    stand.take();
                    if unreadable { stand.unreadable.set(true); } else { set(&stand, work, Foreign); }
                    stand.epoch.set(u64::from(reused));
                    let ended = worker.stop(&stand, &|| panic!("foreign recovery"));
                    if reused {
                        assert!(ended.unwrap_err().to_string().contains("creation time changed"));
                        assert!(stand.take().is_empty());
                        assert!(stand.process(&name).unwrap().is_some());
                    } else {
                        ended.unwrap();
                        assert_eq!(stand.take(), [format!("end process {name}")]);
                        assert_eq!(stand.process(&name).unwrap(), None);
                    }
                }
            }
        }
    }

    #[test]
    fn a_foreign_registration_cannot_supply_a_missing_creation_time() {
        for work in WORKS {
            let stand = machine(Plain);
            let name = work.name("ragon-node");
            set(&stand, work, Guarded);
            let mut worker = held(work);
            stand.unknown_birth.set(true);
            let pid = worker.start(&stand, &|| Ok(()), || Ok(())).unwrap();
            stand.take();
            set(&stand, work, Foreign);
            stand.unknown_birth.set(false);
            let error = worker.stop(&stand, &|| panic!("foreign recovery")).unwrap_err();
            assert!(error.to_string().contains("creation time unknown; process left alone"));
            assert!(stand.take().is_empty());
            assert_eq!(stand.process(&name).unwrap(), Some(pid));
        }
    }

    #[test]
    fn another_programs_process_in_the_place_of_ours_is_not_stopped() {
        for (what, end) in ENDS {
            let stand = machine(Plain);
            set(&stand, Work::Night, Plain);
            let mut held = held(Work::Night);
            held.start(&stand, &|| Ok(()), || Ok(())).unwrap();
            assert!(held.runs(&stand, &|| Ok(()), false).unwrap());
            set(&stand, Work::Night, Foreign);
            stand.run("ragon-node-night");
            stand.take();
            let ended = end(&mut held, &stand);
            if what == "start" { assert!(!ended.unwrap()); }
            else { assert!(ended.unwrap_err().to_string().contains("PID has gone"), "{what}"); }
            assert!(stand.take().is_empty(), "{what}");
        }
    }

    #[test]
    fn the_first_stop_uses_only_an_identified_process() {
        for work in WORKS {
            for pending in [false, true] {
                for (what, end) in ENDS {
                    let stand = machine(Plain);
                    let name = work.name("ragon-node");
                    set(&stand, work, Guarded);
                    let mut worker = held(work);
                    stand.starting.set(pending);
                    let first = worker.start(&stand, &|| Ok(()), || Ok(())).unwrap();
                    assert_eq!(first == 0, pending);
                    stand.starting.set(false);
                    let current = stand.run(&name);
                    set(&stand, work, Foreign);
                    stand.take();
                    let ended = end(&mut worker, &stand);
                    if what != "start" {
                        let why = ended.unwrap_err();
                        assert_eq!(why.kind(), io::ErrorKind::WouldBlock);
                        if !pending { assert!(why.to_string().contains("PID has gone")); }
                    } else {
                        assert!(!ended.unwrap());
                    }
                    assert!(stand.take().is_empty(), "{work:?} {what} pending={pending}");
                    assert_eq!(stand.process(&name).unwrap(), Some(current));
                }
            }
        }
    }

    #[test]
    fn a_start_prepares_only_an_idle_service() {
        let stand = machine(Plain);
        set(&stand, Work::Night, Guarded);
        let mut worker = held(Work::Night);
        worker.start(&stand, &|| Ok(()), || Ok(())).unwrap();
        stand.take();
        stand.replace_on_stop.set(true);
        assert!(worker.start(&stand, &|| Ok(()), || panic!("service is occupied")).is_err());
        assert!(stand.take().is_empty());
    }

    /// Tracker #4391: the worker is exchanged between the last look and the stop, which Windows sends to
    /// the service and not to a process.
    #[test]
    fn a_stop_that_reaches_a_newer_worker_starts_it_again_and_says_so() {
        for work in WORKS {
            let name = work.name("ragon-node");
            for registered in [Plain, Guarded] {
                for (what, end) in ENDS {
                    let cell = format!("{work:?} {what}: {registered:?}");
                    let stand = machine(Plain);
                    set(&stand, work, Guarded);
                    let mut worker = held(work);
                    let old = worker.start(&stand, &|| Ok(()), || Ok(())).unwrap();
                    set(&stand, work, registered);
                    if what == "look" {
                        // Nothing is stopped then.
                        continue;
                    }
                    stand.take();
                    stand.replace_at_control.set(true);
                    let said = end(&mut worker, &stand).expect_err(&cell);
                    assert_eq!(said.kind(), io::ErrorKind::Interrupted, "{cell}");
                    let wanted = format!("{name}: the stop reached a newer worker (process {}), which was started again", old + 100);
                    assert_eq!(said.to_string(), wanted, "{cell}");
                    assert_eq!(stand.take(), [format!("stop {name}"), format!("start {name}")], "{cell}");
                    let again = stand.process(&name).unwrap();
                    assert_eq!(again, Some(old + 200), "{cell}");
                    worker.stop(&stand, &|| Ok(())).unwrap();
                    assert_eq!(stand.take(), [format!("stop {name}")], "{cell}");
                    assert_eq!(stand.process(&name).unwrap(), None, "{cell}");
                }
            }
        }
    }

    #[test]
    fn a_newer_worker_that_does_not_come_back_is_said() {
        let name = "ragon-node-night";
        let exchanged = || {
            let stand = machine(Plain);
            set(&stand, Work::Night, Guarded);
            let mut worker = held(Work::Night);
            worker.start(&stand, &|| Ok(()), || Ok(())).unwrap();
            set(&stand, Work::Night, Guarded);
            stand.take();
            stand.replace_at_control.set(true);
            (stand, worker)
        };
        // It does not start.
        let (stand, mut worker) = exchanged();
        stand.no_start.set(true);
        let said = worker.stop(&stand, &|| Ok(())).unwrap_err().to_string();
        assert!(said.ends_with("which did not start again: it is disabled"), "{said}");
        // It stops only later: a later look starts it, once.
        let (stand, mut worker) = exchanged();
        stand.no_stop.set(true);
        let said = worker.stop(&stand, &|| Ok(())).unwrap_err().to_string();
        assert!(said.ends_with("which has not been restarted; recovery requires a later poll"), "{said}");
        stand.starting.set(true);
        assert!(worker.runs(&stand, &|| Ok(()), false).is_err());
        assert_eq!(stand.take(), [format!("stop {name}")]);
        stand.running.borrow_mut().clear();
        let said = worker.runs(&stand, &|| Ok(()), false).unwrap_err().to_string();
        assert!(said.ends_with("was started again"), "{said}");
        assert_eq!(stand.take(), [format!("start {name}")]);
        assert!(!worker.runs(&stand, &|| Ok(()), false).unwrap());
        assert!(stand.take().is_empty());
        // The service manager does not say who took it: that is said, and nothing is started.
        let (stand, mut worker) = exchanged();
        stand.unnamed.set(true);
        let said = worker.stop(&stand, &|| Ok(())).unwrap_err().to_string();
        assert!(said.contains("it is not known which worker the stop reached"), "{said}");
        assert_eq!(stand.take(), [format!("stop {name}")]);
    }

    #[test]
    fn recovery_refuses_a_stale_stop_pending_pid() {
        for offset in [0, 100] {
            let stand = machine(Plain);
            set(&stand, Work::Night, Guarded);
            let mut worker = held(Work::Night);
            let intended = worker.start(&stand, &|| Ok(()), || Ok(())).unwrap();
            stand.take();
            stand.replace_at_control.set(true);
            stand.pending_reply.set(Some(intended + offset));
            let result = worker.stop(&stand, &|| Ok(()));
            assert_eq!(stand.take(), ["stop ragon-node-night"]);
            assert!(result.unwrap_err().to_string().contains("not known which worker"));
        }
    }

    #[test]
    fn changing_ownership_during_recovery_preparation_prevents_the_start() {
        for deferred in [false, true] {
            let stand = machine(Plain);
            set(&stand, Work::Jobs, Guarded);
            let mut worker = held(Work::Jobs);
            worker.start(&stand, &|| Ok(()), || Ok(())).unwrap();
            stand.take();
            stand.replace_at_control.set(true);
            let change = || { set(&stand, Work::Jobs, Foreign); Ok(()) };
            let error = if deferred {
                stand.no_stop.set(true);
                worker.stop(&stand, &|| Ok(())).unwrap_err();
                stand.running.borrow_mut().clear();
                worker.runs(&stand, &change, false).unwrap_err()
            } else {
                worker.stop(&stand, &change).unwrap_err()
            };
            assert!(error.to_string().contains("registration changed"));
            assert_eq!(stand.take(), ["stop ragon-node-jobs"]);
            assert!(!stand.running.borrow().contains_key("ragon-node-jobs"));
        }
    }

    #[test]
    fn recovery_refuses_a_changed_registration_at_the_later_poll() {
        let stand = machine(Plain);
        set(&stand, Work::Jobs, Guarded);
        let mut worker = held(Work::Jobs);
        worker.start(&stand, &|| Ok(()), || Ok(())).unwrap();
        stand.take();
        stand.replace_at_control.set(true);
        stand.no_stop.set(true);
        let stopped = worker.stop(&stand, &|| Ok(())).unwrap_err();
        assert_eq!(stand.take(), ["stop ragon-node-jobs"]);
        set(&stand, Work::Jobs, Foreign);
        stand.running.borrow_mut().clear();
        let later = worker.runs(&stand, &|| Ok(()), false).unwrap_err();
        assert!(stand.take().is_empty(), "{later}");
        assert!(later.to_string().contains("registration"), "{later}");
        assert!(stopped.to_string().contains("has not been restarted"), "{stopped}");
    }

    #[test]
    fn an_unknown_running_process_waits_for_identification() {
        for work in WORKS {
            let stand = machine(Plain);
            let name = work.name("ragon-node");
            set(&stand, work, Guarded);
            let mut worker = held(work);
            stand.starting.set(true);
            assert_eq!(worker.start(&stand, &|| Ok(()), || Ok(())).unwrap(), 0);
            stand.take();
            assert!(worker.runs(&stand, &|| Ok(()), true).is_err());
            assert!(worker.stop(&stand, &|| Ok(())).is_err());
            assert!(worker.start(&stand, &|| Ok(()), || panic!("already starting")).is_err());
            set(&stand, work, Foreign);
            stand.starting.set(false);
            assert!(worker.runs(&stand, &|| Ok(()), false).is_err());
            assert!(worker.stop(&stand, &|| Ok(())).is_err());
            assert!(stand.take().is_empty());
            set(&stand, work, Guarded);
            assert!(!worker.runs(&stand, &|| Ok(()), true).unwrap());
            assert_eq!(stand.take(), [format!("stop {name}")]);
        }
    }

    /// "It is gone" would be taken for the end of the worker, and nobody would look again.
    #[test]
    fn a_worker_that_may_run_is_never_reported_gone() {
        let stand = machine(Plain);
        set(&stand, Work::Night, Plain);
        stand.run("ragon-node-night");
        let mut fresh = held(Work::Night);
        stand.unreadable.set(true);
        assert!(fresh.runs(&stand, &|| Ok(()), false).is_err());
        assert!(fresh.runs(&stand, &|| Ok(()), true).is_err());
        assert!(fresh.stop(&stand, &|| Ok(())).is_err());
        assert!(fresh.start(&stand, &|| Ok(()), || Ok(())).is_err());
        assert!(stand.take().is_empty());
        // One that it saw as its own is stopped although nobody can read the registration.
        stand.unreadable.set(false);
        assert!(fresh.runs(&stand, &|| Ok(()), false).unwrap());
        stand.unreadable.set(true);
        assert!(!fresh.runs(&stand, &|| Ok(()), true).unwrap());
        assert_eq!(stand.take(), ["end process ragon-node-night"]);
        // One that does not stop.
        stand.unreadable.set(false);
        stand.run("ragon-node-night");
        stand.no_stop.set(true);
        assert!(fresh.runs(&stand, &|| Ok(()), true).is_err());
        assert!(fresh.stop(&stand, &|| Ok(())).is_err());
        set(&stand, Work::Night, Foreign);
        assert!(fresh.runs(&stand, &|| Ok(()), false).is_err());
        stand.no_stop.set(false);
        assert!(!fresh.runs(&stand, &|| Ok(()), false).unwrap());
        assert!(!stand.running.borrow().contains_key("ragon-node-night"));
    }

    #[test]
    fn a_start_that_is_refused_leaves_nothing_running() {
        let stand = machine(Plain);
        set(&stand, Work::Night, Guarded);
        stand.run("ragon-node-night");
        let refused = held(Work::Night).start(&stand, &|| Ok(()), || Err(waits("not now".into())));
        assert_eq!(refused.unwrap_err().to_string(), "not now");
        assert_eq!(stand.take(), ["stop ragon-node-night"]);
    }

    #[test]
    fn the_uninstall_finds_this_nodes_service_and_no_other() {
        for work in WORKS {
            for (state, wanted) in [(Absent, Ok(None)), (Plain, Ok(Some(false))), (Guarded, Ok(Some(true))), (Foreign, Err(io::ErrorKind::AlreadyExists))] {
                let stand = machine(Plain);
                set(&stand, work, state);
                let found = installed(&stand, RESCUE, work, "ragon-node", PROGRAM);
                assert_eq!(found.map(|own| own.map(|own| own.guarded)).map_err(|e| e.kind()), wanted, "{work:?}: {state:?}");
            }
        }
    }
}
