//! The computer on a Mac (spec W2, W3, W10, tracker #197): `launchd`'s services, and what the kernel
//! says about memory and locks. Everything reads as unknown, and nothing is done, unless this runs as
//! the system account for a home that belongs to an ordinary one.
//!
//! macOS cannot lock the memory of a whole process and has no setting that spares one when memory runs
//! out. Both are shown as unavailable, and what needs them is skipped. The model is watched and never
//! started; the rollback (#198) and a restart of the computer are refused.

use crate::child;
use crate::launchd::{Services, System};
use crate::local::{self, Account, LOOK, Model};
use crate::program::{role, settings};
use crate::repair::{Control, Machine, Pressure, Turn, Unit};
use crate::service::Platform;
use crate::{Action, Observation, Readiness, RequestResult, Role, Service};
use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SYSCTL: &str = "/usr/sbin/sysctl";

pub struct Real;

impl System for Real {
    fn run(&mut self, command: &[&str], limit: Duration) -> Option<(i32, String)> {
        let line: Vec<String> = command.iter().map(|word| (*word).to_owned()).collect();
        child::run(&line, limit)
    }

    fn is_roots(&self, file: &Path) -> bool {
        fs::symlink_metadata(file).is_ok_and(|found| found.is_file()) && local::is_protected(file)
    }

    fn exists(&self, file: &Path) -> bool {
        fs::symlink_metadata(file).is_ok()
    }
}

pub struct Mac {
    home: PathBuf,
    services: Services<Real>,
    model: Model,
}

impl Mac {
    pub fn new(home: PathBuf) -> Self {
        Self {
            home,
            services: Services::new(Real),
            model: Model::default(),
        }
    }

    fn account(&self) -> Option<Account> {
        Account::of(&self.home)
    }
}

fn sysctl(name: &str) -> Option<String> {
    let (_, text) = Real
        .run(&[SYSCTL, "-n", name], LOOK)
        .filter(|(code, _)| *code == 0)?;
    Some(text.trim().to_owned())
}

/// The kernel's own level: 1 is normal, 2 is a warning, 4 is critical.
fn low_pressure(level: &str) -> Option<bool> {
    match level {
        "1" => Some(true),
        "2" | "4" => Some(false),
        _ => None,
    }
}

fn boot_number(id: &str) -> Option<u64> {
    u64::from_str_radix(id.replace('-', "").get(..16)?, 16).ok()
}

/// Whether another process holds the whole-file lock on one of these files. The kernel is asked and
/// no lock is taken, so that looking never stands in an update's way. `None`: it cannot be told.
fn is_locked(files: &[PathBuf]) -> Option<bool> {
    use rustix::process::{Flock, FlockType, fcntl_getlk};
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    for path in files {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(i32::try_from(flags.bits()).ok()?)
            .open(path);
        let file = match file {
            Err(error) if matches!(error.kind(), ErrorKind::NotFound) => continue,
            // The account may have put a link there, which no update of Ragon does.
            Err(_) => return None,
            Ok(file) => file,
        };
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        let asked = Flock::from(FlockType::WriteLock);
        if fcntl_getlk(&file, &asked).ok()?.is_some() {
            return Some(true);
        }
    }
    Some(false)
}

impl Machine for Mac {
    fn platform(&self) -> Platform {
        Platform::MacOs
    }

    /// With the switch: this is asked again right before every action.
    fn role(&mut self) -> Role {
        if settings(&self.home).primary_watchdog {
            role(&self.home)
        } else {
            Role::Unknown
        }
    }

    fn now(&mut self) -> u64 {
        local::now()
    }

    fn boot(&mut self) -> u64 {
        sysctl("kern.bootsessionuuid")
            .and_then(|id| boot_number(&id))
            .unwrap_or(0)
    }

    fn unit(&mut self, service: Service) -> Unit {
        if self.account().is_none() {
            return Unit::Unknown;
        }
        self.services.unit(&self.home, service, Instant::now())
    }

    fn turn(&mut self, service: Service, _unit: Unit) -> Turn {
        match self.account() {
            None => Turn::Unknown,
            Some(_) => self.services.turn(service, Instant::now()),
        }
    }

    fn restart(&mut self, service: Service, _unit: Unit) -> RequestResult {
        // One step may restart several services, which takes time: the owner may have switched off.
        if self.account().is_none() || self.role() != Role::Primary {
            return RequestResult::Refused;
        }
        self.services.restart(service)
    }

    fn settled(&mut self, service: Service) -> bool {
        local::settled(|| self.unit(service) == Unit::Passing)
    }

    fn has(&mut self, control: Control) -> bool {
        match control {
            Control::ServiceManager => self.account().is_some(),
            Control::MemoryPressure => self.pressure().is_some(),
            // The first two do not exist on macOS. The manual start checks and guards in one go, and
            // there is no way to ask for the check alone.
            Control::LockedMemory
            | Control::MemoryPriority
            | Control::StartCheck
            | Control::LoadGuard => false,
            // Nothing here arms such a timer yet.
            Control::HardwareReset => false,
        }
    }

    fn pressure(&mut self) -> Option<Pressure> {
        let low = low_pressure(&sysctl("kern.memorystatus_vm_pressure_level")?)?;
        Some(Pressure {
            low,
            at: self.now(),
        })
    }

    fn disk(&mut self) -> Readiness {
        if self.account().is_none() {
            return Readiness::Unknown;
        }
        local::disk(&self.home)
    }

    fn home(&mut self) -> (PathBuf, u32) {
        // No file belongs to the highest number, so without an account there is no cache.
        let user = self.account().map_or(u32::MAX, |account| account.user);
        (self.home.clone(), user)
    }

    fn model(&mut self) -> Readiness {
        if self.account().is_none() {
            return Readiness::Unknown;
        }
        self.model.look()
    }

    fn start_check(&mut self) -> bool {
        false
    }

    fn start_model(&mut self) -> RequestResult {
        RequestResult::Refused
    }

    fn finish(&mut self, sample: &mut Observation) {
        local::finish(sample, is_locked(&local::update_locks(&self.home)));
    }

    /// What starts with this computer cannot be listed here yet.
    fn boot_starts_no_model(&mut self) -> bool {
        false
    }

    fn escalate(&mut self, _action: Action) -> RequestResult {
        RequestResult::Refused
    }
}

#[cfg(test)]
mod tests;
