//! The watchdog's own repairs (spec W3, W5, W10, tracker #197): one service of the manifest, the
//! services that failed with the web server, the listed caches, and the one guarded model start.
//! [`Machine`] reads and acts; what may be done, in which order and why not is decided here, first
//! for the sample and once more right before the action. The switch and the primary's role are
//! [`crate::tick`]'s: with either missing, nothing in here is called.
//!
//! `linux`, `mac` and `windows` implement [`Machine`].

use crate::service::Platform;
use crate::status::service_name;
use crate::{
    Action, ModelSafety, Observation, Probes, Readiness, RecoveryWindow, RequestResult, Role,
    SERVICES, Service, ServiceManager, manifest, reclaim,
};
use std::cell::{Cell, RefCell, RefMut};
use std::path::PathBuf;

/// A pressure reading older than this proves nothing about a load that starts now.
pub const PRESSURE_FRESH_S: u64 = 10;
/// A bridge waits this long for a web server that starts. Longer than it takes to prove a hang.
const WEB_START_S: u64 = 120;

/// One service as its manager and its own readiness check describe it, together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    /// Not installed, not switched on, or stopped by its owner.
    Off,
    /// The name is taken by something that Ragon did not install in this form. Only reported.
    Unmanaged,
    Starting,
    Passing,
    /// Its manager has given up on it.
    Dead,
    /// Its process lives and does not answer within the check's deadline, or none of them lives for long
    /// and its manager starts it again and again: that manager has not given up on it.
    Hung,
    Unknown,
}

impl Unit {
    fn failed(self) -> bool {
        matches!(self, Self::Dead | Self::Hung)
    }

    fn readiness(self) -> Readiness {
        match self {
            Self::Off => Readiness::Disabled,
            Self::Starting => Readiness::Starting,
            Self::Passing => Readiness::Passing,
            Self::Dead | Self::Hung => Readiness::Failed,
            Self::Unmanaged | Self::Unknown => Readiness::Unknown,
        }
    }
}

/// Whose turn it is in the three tries that all watchers of a node share (NODE_HEALTH N3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    Free,
    /// The wait before the next try, or another watcher's repair, has not ended.
    Later,
    Spent,
    Unknown,
}

/// What a repair needs of the operating system or of Ragon's installation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    ServiceManager,
    /// The watchdog's own memory is locked.
    LockedMemory,
    /// The system spares the watchdog when memory runs out.
    MemoryPriority,
    MemoryPressure,
    /// The safety check of the manual model start.
    StartCheck,
    /// The guard that ends a model load before the computer freezes.
    LoadGuard,
}

pub const CONTROLS: [Control; 6] = [
    Control::ServiceManager,
    Control::LockedMemory,
    Control::MemoryPriority,
    Control::MemoryPressure,
    Control::StartCheck,
    Control::LoadGuard,
];

/// Everything a model start needs: during a load the memory runs out first.
const MODEL_CONTROLS: [Control; 5] = [
    Control::LockedMemory,
    Control::MemoryPriority,
    Control::MemoryPressure,
    Control::StartCheck,
    Control::LoadGuard,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pressure {
    pub low: bool,
    /// Unix seconds.
    pub at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Restart(Service),
    Reclaim,
    StartModel,
    Reboot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    Missing(Control),
    TriesSpent,
    TriesUnknown,
    WebDown,
    NoCache,
    DeleteUnsafe,
    StalePressure,
    HighPressure,
    CheckRefused,
    /// A softer step that applies to this fault was not tried.
    SofterStepUntried,
    DiskNotFree,
    /// A model would start with the computer, or that cannot be told.
    ModelAtBoot,
}

/// Fixed words only: the status page shows them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub unmanaged: Vec<Service>,
    pub unavailable: Vec<Control>,
    pub skipped: Vec<(Step, Skip)>,
}

impl Report {
    pub(crate) fn unmanaged(&self) -> Vec<String> {
        let names = self.unmanaged.iter();
        names.map(|key| service_name(*key).to_owned()).collect()
    }

    pub(crate) fn unavailable(&self) -> Vec<String> {
        let controls = self.unavailable.iter();
        controls
            .map(|control| control_text(*control).to_owned())
            .collect()
    }

    pub(crate) fn skipped(&self) -> Vec<String> {
        let skipped = self.skipped.iter();
        skipped
            .map(|(step, skip)| {
                let step = match step {
                    Step::Restart(service) => format!("restart of {}", service_name(*service)),
                    Step::Reclaim => "removal of caches".to_owned(),
                    Step::StartModel => "start of the model".to_owned(),
                    Step::Reboot => "restart of the computer".to_owned(),
                };
                format!("{step}: {}", skip_text(*skip))
            })
            .collect()
    }
}

fn control_text(control: Control) -> &'static str {
    match control {
        Control::ServiceManager => "service manager",
        Control::LockedMemory => "locked memory for the watchdog",
        Control::MemoryPriority => "protection of the watchdog when memory runs out",
        Control::MemoryPressure => "memory pressure reading",
        Control::StartCheck => "safety check of the model start",
        Control::LoadGuard => "memory guard during a model load",
    }
}

fn skip_text(skip: Skip) -> String {
    match skip {
        Skip::Missing(control) => format!("unavailable: {}", control_text(control)),
        Skip::TriesSpent => "all tries are spent".to_owned(),
        Skip::TriesUnknown => "the record of tries cannot be read".to_owned(),
        Skip::WebDown => "the web server is not running".to_owned(),
        Skip::NoCache => "no removable cache".to_owned(),
        Skip::DeleteUnsafe => "this system cannot delete safely".to_owned(),
        Skip::StalePressure => "the memory pressure reading is too old".to_owned(),
        Skip::HighPressure => "memory pressure is high".to_owned(),
        Skip::SofterStepUntried => "a softer repair was not tried".to_owned(),
        Skip::DiskNotFree => "the disk is full or cannot be read".to_owned(),
        Skip::ModelAtBoot => {
            "a model would start with the computer, or that cannot be told".to_owned()
        }
        Skip::CheckRefused => "the safety check refused".to_owned(),
    }
}

/// The computer. Every call ends within its own deadline.
pub trait Machine {
    fn platform(&self) -> Platform;
    /// Whether this is the confirmed primary, from trusted local state.
    fn role(&mut self) -> Role;
    /// Unix seconds.
    fn now(&mut self) -> u64;
    fn boot(&mut self) -> u64;
    fn unit(&mut self, service: Service) -> Unit;
    /// Asks the node's shared record, which takes note of the failure, and restarts nothing.
    fn turn(&mut self, service: Service, unit: Unit) -> Turn;
    /// One restart of the service under its [`manifest::identity`], counted in the shared record
    /// before the manager is asked. Returns once the manager has answered.
    fn restart(&mut self, service: Service, unit: Unit) -> RequestResult;
    /// Waits, for a bounded time, until a restarted service answers.
    fn settled(&mut self, service: Service) -> bool;
    fn has(&mut self, control: Control) -> bool;
    fn pressure(&mut self) -> Option<Pressure>;
    /// Failed means the disk is full.
    fn disk(&mut self) -> Readiness;
    /// The installation's home and its account.
    fn home(&mut self) -> (PathBuf, u32);
    fn model(&mut self) -> Readiness;
    /// The check that the manual model start makes, and nothing more.
    fn start_check(&mut self) -> bool;
    /// The manual model start itself, which checks again and guards the load. Never the engine, a
    /// container or a service manager.
    fn start_model(&mut self) -> RequestResult;
    /// Whether an update is running, and what the last two steps need (see [`crate::rollback`]).
    fn finish(&mut self, sample: &mut Observation);
    /// Positive evidence that nothing on this computer loads a model by itself when it starts
    /// (spec W3: a reboot must not stand in for the guarded model start).
    fn boot_starts_no_model(&mut self) -> bool;
    /// [`Action::Rollback`] and [`Action::SoftwareReboot`], after the checks made here.
    fn escalate(&mut self, action: Action) -> RequestResult;
}

/// The two halves that [`crate::tick`] wants, over one machine: pass `&mut &repairs` for both.
pub struct Repairs<M> {
    machine: RefCell<M>,
    report: RefCell<Report>,
    /// The web server failed in this incident, so what needs it may have failed with it.
    web_failed: RefCell<bool>,
    /// Since when the web server has been starting without an end.
    web_starting: Cell<Option<u64>>,
}

impl<M: Machine> Repairs<M> {
    pub fn new(machine: M) -> Self {
        Self {
            machine: RefCell::new(machine),
            report: RefCell::default(),
            web_failed: RefCell::default(),
            web_starting: Cell::default(),
        }
    }

    fn machine(&self) -> RefMut<'_, M> {
        self.machine.borrow_mut()
    }

    /// Why this failed service is not restarted now.
    fn restartable(machine: &mut M, service: Service, unit: Unit) -> Result<(), Skip> {
        if !machine.has(Control::ServiceManager) {
            return Err(Skip::Missing(Control::ServiceManager));
        }
        if let Some(needed) = manifest::needs(service)
            && machine.unit(needed) != Unit::Passing
        {
            return Err(Skip::WebDown);
        }
        if service == Service::CodeIndex {
            calm(machine)?;
        }
        match machine.turn(service, unit) {
            Turn::Free => Ok(()),
            Turn::Spent => Err(Skip::TriesSpent),
            Turn::Later | Turn::Unknown => Err(Skip::TriesUnknown),
        }
    }

    fn restart(&self, service: Service) -> RequestResult {
        let mut machine = self.machine();
        let unit = machine.unit(service);
        if !unit.failed() || Self::restartable(&mut machine, service, unit).is_err() {
            return RequestResult::Refused;
        }
        machine.restart(service, unit)
    }

    /// The failed services in their order. One that needs the web server waits for its answer.
    fn restart_group(&self) -> RequestResult {
        let mut result = RequestResult::Refused;
        for service in manifest::GROUP {
            match self.restart(service) {
                RequestResult::Submitted => {
                    self.machine().settled(service);
                    result = RequestResult::Submitted;
                }
                RequestResult::Failed if result == RequestResult::Refused => {
                    result = RequestResult::Failed;
                }
                RequestResult::Failed | RequestResult::Refused => {}
            }
        }
        result
    }
}

/// Memory pressure that was read just now and is low.
fn calm(machine: &mut impl Machine) -> Result<(), Skip> {
    let missing = Skip::Missing(Control::MemoryPressure);
    if !machine.has(Control::MemoryPressure) {
        return Err(missing);
    }
    let pressure = machine.pressure().ok_or(missing)?;
    let age = machine.now().checked_sub(pressure.at);
    if age.is_none_or(|age| age > PRESSURE_FRESH_S) {
        return Err(Skip::StalePressure);
    }
    pressure.low.then_some(()).ok_or(Skip::HighPressure)
}

fn reclaimable(machine: &mut impl Machine) -> Result<(PathBuf, u32), Skip> {
    if !reclaim::SUPPORTED || machine.platform() == Platform::Windows {
        return Err(Skip::DeleteUnsafe);
    }
    let (home, account) = machine.home();
    if !reclaim::possible(&home, account) {
        return Err(Skip::NoCache);
    }
    Ok((home, account))
}

/// Why the computer is not restarted now for a failed service. The policy puts the restart behind
/// every softer step that is allowed; this covers the ones that were skipped rather than tried.
fn rebootable(
    machine: &mut impl Machine,
    services: &[Readiness; SERVICES.len()],
    disk: Readiness,
    skipped: &[(Step, Skip)],
) -> Result<(), Skip> {
    let web_failed = SERVICES
        .into_iter()
        .zip(services)
        .any(|(service, status)| service == Service::Web && *status == Readiness::Failed);
    let untried = skipped.iter().any(|(step, skip)| {
        matches!(step, Step::Restart(_))
            && match skip {
                Skip::TriesSpent => false,
                // The web server's own restart was the softer step for what needs it.
                Skip::WebDown => !web_failed,
                _ => true,
            }
    });
    if untried {
        return Err(Skip::SofterStepUntried);
    }
    // A restart frees no disk.
    if disk != Readiness::Passing {
        return Err(Skip::DiskNotFree);
    }
    machine
        .boot_starts_no_model()
        .then_some(())
        .ok_or(Skip::ModelAtBoot)
}

fn model_startable(machine: &mut impl Machine) -> Result<(), Skip> {
    if let Some(missing) = MODEL_CONTROLS
        .into_iter()
        .find(|control| !machine.has(*control))
    {
        return Err(Skip::Missing(missing));
    }
    calm(machine)?;
    machine
        .start_check()
        .then_some(())
        .ok_or(Skip::CheckRefused)
}

impl<M: Machine> Probes for &Repairs<M> {
    fn role(&mut self) -> Role {
        self.machine().role()
    }

    fn observe(&mut self) -> Observation {
        let machine = &mut *self.machine();
        let units = SERVICES.map(|service| machine.unit(service));
        let mut sample = Observation {
            now: machine.now(),
            boot: machine.boot(),
            services: units.map(Unit::readiness),
            service_restart_allowed: [false; SERVICES.len()],
            disk: machine.disk(),
            model: machine.model(),
            window: RecoveryWindow::Ready,
            cache_reclaim_allowed: false,
            group_restart_allowed: false,
            model_safety: ModelSafety::UnsafeOrUnavailable,
            update_failure: None,
            rollback_allowed: false,
            reboot_allowed: false,
        };
        machine.finish(&mut sample);
        let mut report = Report {
            unavailable: CONTROLS
                .into_iter()
                .filter(|control| !machine.has(*control))
                .collect(),
            ..Report::default()
        };
        let mut web_failed = self.web_failed.borrow_mut();
        *web_failed &= units.iter().any(|unit| unit.failed());
        let starting = SERVICES
            .into_iter()
            .zip(units)
            .any(|found| found == (Service::Web, Unit::Starting));
        let since = self.web_starting.get().unwrap_or(sample.now);
        self.web_starting.set(starting.then_some(since));
        let web_may_come = starting && sample.now.saturating_sub(since) < WEB_START_S;
        for (index, (service, unit)) in SERVICES.into_iter().zip(units).enumerate() {
            if unit == Unit::Unmanaged {
                report.unmanaged.push(service);
            }
            // While an update runs, nothing takes note of a failure or uses up a turn.
            if !unit.failed() || sample.window == RecoveryWindow::ManualUpdate {
                continue;
            }
            *web_failed |= service == Service::Web;
            sample.group_restart_allowed |= manifest::needs(service).is_some() && *web_failed;
            // The web server that it needs is still coming up, or not proven hung yet: no verdict.
            if web_may_come && manifest::needs(service) == Some(Service::Web)
                || machine.has(Control::ServiceManager)
                    && machine.turn(service, unit) == Turn::Later
            {
                if sample.window == RecoveryWindow::Ready {
                    sample.window = RecoveryWindow::OrdinaryRecovery;
                }
                continue;
            }
            match Repairs::restartable(machine, service, unit) {
                Ok(()) => sample.service_restart_allowed[index] = true,
                Err(skip) => report.skipped.push((Step::Restart(service), skip)),
            }
        }
        // The group can do nothing unless one of its members can be restarted.
        sample.group_restart_allowed &= sample.service_restart_allowed.contains(&true);
        if sample.disk == Readiness::Failed {
            match reclaimable(machine) {
                Ok(_) => sample.cache_reclaim_allowed = true,
                Err(skip) => report.skipped.push((Step::Reclaim, skip)),
            }
        }
        if sample.model == Readiness::Failed {
            match model_startable(machine) {
                Ok(()) => sample.model_safety = ModelSafety::FreshLowAndManualStartAllowed,
                Err(skip) => report.skipped.push((Step::StartModel, skip)),
            }
        }
        if sample.services.contains(&Readiness::Failed) && sample.window == RecoveryWindow::Ready {
            match rebootable(machine, &sample.services, sample.disk, &report.skipped) {
                Ok(()) => sample.reboot_allowed = true,
                Err(skip) => report.skipped.push((Step::Reboot, skip)),
            }
        }
        *self.report.borrow_mut() = report;
        sample
    }

    fn report(&self) -> Report {
        self.report.borrow().clone()
    }
}

impl<M: Machine> ServiceManager for &Repairs<M> {
    fn request(&mut self, action: Action) -> RequestResult {
        match action {
            Action::RestartService(service) => self.restart(service),
            Action::RestartGroup => self.restart_group(),
            Action::ReclaimCaches => {
                let machine = &mut *self.machine();
                if machine.disk() != Readiness::Failed {
                    return RequestResult::Refused;
                }
                match reclaimable(machine) {
                    Err(_) => RequestResult::Refused,
                    Ok((home, account)) if reclaim::run(&home, account).files > 0 => {
                        RequestResult::Submitted
                    }
                    Ok(_) => RequestResult::Failed,
                }
            }
            Action::StartModel => {
                let machine = &mut *self.machine();
                if machine.model() != Readiness::Failed || model_startable(machine).is_err() {
                    return RequestResult::Refused;
                }
                machine.start_model()
            }
            Action::Rollback { .. } => self.machine().escalate(action),
            Action::SoftwareReboot => {
                let machine = &mut *self.machine();
                let failed = SERVICES.map(|service| machine.unit(service).failed());
                if !failed.contains(&true)
                    || machine.disk() != Readiness::Passing
                    || !machine.boot_starts_no_model()
                {
                    return RequestResult::Refused;
                }
                machine.escalate(action)
            }
        }
    }
}
