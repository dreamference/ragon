//! Primary watchdog policy and durable action reservations (tracker #193).
//! Platform adapters supply trusted local probes and execute typed requests.

pub mod alert;
mod child;
pub mod console;
#[cfg(unix)]
mod install;
#[cfg(any(target_os = "macos", all(test, unix)))]
mod launchd;
mod ledger;
#[cfg(target_os = "linux")]
mod linux;
mod local;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(any(target_os = "macos", test))]
mod mac_acl;
pub mod manifest;
mod policy;
pub mod program;
pub mod reclaim;
pub mod repair;
pub mod rollback;
pub mod service;
pub mod shared;
pub mod status;
#[cfg(any(windows, test))]
mod windows;

pub use ledger::FileLedger;
pub use policy::*;
#[cfg(windows)]
pub use windows::install::program as installed_program;

use serde::Deserialize;
use std::io;
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub primary_watchdog: bool,
}

impl Settings {
    /// Read the effective machine configuration supplied by the caller.
    /// A caller must treat a parse error as disabled.
    pub fn from_toml(config: &str) -> Result<Self, toml::de::Error> {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Config {
            features: Settings,
        }
        toml::from_str::<Config>(config).map(|config| config.features)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Primary,
    NonPrimary,
    Unknown,
}

pub trait Probes {
    /// Resolve primary ownership from trusted local state.
    fn role(&mut self) -> Role;
    /// Read bounded local readiness and host-safety evidence while holding the repair lease.
    fn observe(&mut self) -> Observation;
    /// What the last sample found missing, skipped and left alone, for the status page.
    fn report(&self) -> repair::Report {
        repair::Report::default()
    }
}

pub trait ServiceManager {
    /// Request the fixed local action once. Adapters must revalidate the action's
    /// live safety preconditions, use the manual model-start entry point, and avoid retries.
    fn request(&mut self, action: Action) -> RequestResult;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestResult {
    Submitted,
    Refused,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Idle,
    LeaseBusy,
    Waiting,
    Healthy,
    Recovered,
    AlertOnly,
    Requested(Action, RequestResult),
}

/// Evaluate one sample, opening the existing protected ledger only when enabled
/// on the confirmed primary. The ledger lock also serves as the local repair lease.
/// The privileged watchdog owns the ledger and lease. Node-monitor observes
/// read-only, and update registers transactions through the watchdog authority.
pub fn tick(
    settings: Settings,
    path: &Path,
    probes: &mut impl Probes,
    manager: &mut impl ServiceManager,
) -> Outcome {
    if !settings.primary_watchdog || probes.role() != Role::Primary {
        return Outcome::Idle;
    }
    let mut store = match FileLedger::try_open(path) {
        Ok(store) => store,
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Outcome::LeaseBusy,
        Err(_) => return Outcome::AlertOnly,
    };
    tick_locked(&mut store, probes, manager).unwrap_or(Outcome::AlertOnly)
}

trait Store {
    fn record(&self) -> policy::Record;
    /// Return success only when the replacement survives loss of power.
    fn persist(&mut self, record: policy::Record) -> io::Result<()>;
}

fn tick_locked(
    store: &mut impl Store,
    probes: &mut impl Probes,
    manager: &mut impl ServiceManager,
) -> io::Result<Outcome> {
    let current = store.record();
    let mut next = current;
    let (outcome, action) = next.evaluate(probes.observe());
    if next != current {
        store.persist(next)?;
    }
    if let Some(action) = action {
        // A reservation is spent even if ownership changed or the request's outcome is uncertain.
        if probes.role() != Role::Primary {
            return Ok(Outcome::Idle);
        }
        return Ok(Outcome::Requested(action, manager.request(action)));
    }
    Ok(outcome)
}

/// The last steps of `uninstall`, after its service: the watchdog's own folder when it is asked for, whether or
/// not the service went, and the program only when both did. It is what the next try runs.
pub(crate) fn take_back(
    service: std::io::Result<()>,
    folder: Option<&std::path::Path>,
    program: impl FnOnce() -> std::io::Result<()>,
) -> std::io::Result<()> {
    let folder = folder.map_or(Ok(()), |folder| match std::fs::remove_dir_all(folder) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    });
    service.and(folder)?;
    program()
}

#[cfg(test)]
mod alert_tests;
#[cfg(test)]
mod repair_tests;
#[cfg(test)]
mod status_tests;
#[cfg(test)]
mod tests;
