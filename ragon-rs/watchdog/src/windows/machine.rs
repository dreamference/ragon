use super::access::Closed;
use super::api::{self, Known};
use super::scm::{Services, Shown, System};
use super::{RESCUE, child};
use crate::local::{self, LOOK, Model};
use crate::program::{role, settings};
use crate::repair::{Control, Machine, Pressure, Turn, Unit};
use crate::service::{MEMORY_BYTES, Platform};
use crate::{Action, Observation, Readiness, RequestResult, Role, Service, rollback};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;

const GIB: u64 = 1 << 30;
/// The rest of the ceiling is for what is used only now and then.
const RESIDENT_BYTES: u64 = MEMORY_BYTES - (1 << 20);

struct Real {
    programs: String,
}

impl System for Real {
    fn show(&mut self, name: &str) -> Option<Option<Shown>> {
        api::show(name)
    }

    fn restart(
        &mut self,
        name: &str,
        limit: Duration,
        allowed: &mut dyn FnMut() -> bool,
    ) -> io::Result<Option<()>> {
        api::restart(name, limit, allowed)
    }

    fn is_protected(&self, program: &Path) -> bool {
        api::is_closed(program, Closed::Write)
    }

    fn programs(&self) -> &str {
        &self.programs
    }
}

/// `ragon-rescue`, which is asked for the state of an update and nothing more.
struct Rescue {
    program: PathBuf,
    record: PathBuf,
}

impl rollback::Rescue for Rescue {
    fn installed(&mut self) -> bool {
        self.program.exists() || self.record.exists()
    }

    fn run(&mut self, arguments: &[&str]) -> Option<(i32, String)> {
        if !api::is_closed(&self.program, Closed::Write) {
            return None;
        }
        let mut line = vec![self.program.to_str()?.to_owned()];
        line.extend(arguments.iter().map(|word| (*word).to_owned()));
        child::run(&line, LOOK)
    }
}

pub struct Windows {
    home: PathBuf,
    services: Services<Real>,
    model: Model,
    rescue: Rescue,
    /// The files that `ragon update` locks while it changes this installation.
    locks: [PathBuf; 2],
    is_system: bool,
    is_resident: bool,
}

impl Windows {
    /// # Errors
    /// Windows does not say where its own folders are.
    pub fn new(home: PathBuf) -> io::Result<Self> {
        let programs = api::known(Known::Programs)?;
        let update = api::known(Known::Data)?.join("Ragon-Update");
        let [least, most] = [RESIDENT_BYTES, MEMORY_BYTES]
            .map(|bytes| usize::try_from(bytes).unwrap_or(usize::MAX));
        Ok(Self {
            services: Services::new(Real {
                programs: programs.to_string_lossy().into_owned(),
            }),
            model: Model::default(),
            rescue: Rescue {
                program: programs.join(RESCUE),
                record: update.join("record.json"),
            },
            locks: [
                home.join(r"AppData\Local\Programs\Ragon\bin\.install.lock"),
                update.join("update.lock"),
            ],
            is_system: api::is_system(),
            is_resident: api::keep_resident(least, most),
            home,
        })
    }

    /// Looked up each time.
    fn may_repair(&self) -> bool {
        self.is_system && fs::symlink_metadata(&self.home).is_ok_and(|home| home.is_dir())
    }
}

/// The node's role, while the switch is on.
fn switched_role(home: &Path) -> Role {
    if settings(home).primary_watchdog {
        role(home)
    } else {
        Role::Unknown
    }
}

/// Little is left when a tenth of the memory is, or 8 GiB of a large one.
fn low_pressure(all: u64, free: u64) -> bool {
    free >= (all / 10).min(8 * GIB)
}

/// Whether another program holds the whole-file lock on one of these files. Windows refuses to read
/// from such a file, so no lock is taken and looking never stands in an update's way. `None`: it
/// cannot be told.
fn is_locked(files: &[PathBuf]) -> Option<bool> {
    for path in files {
        match fs::symlink_metadata(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            // The account may have put a link there, which no update of Ragon does.
            Ok(found) if found.is_file() => {}
            _ => return None,
        }
        match File::open(path).and_then(|mut file| file.read(&mut [0])) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION.cast_signed()) => {
                return Some(true);
            }
            Err(_) => return None,
        }
    }
    Some(false)
}

impl Machine for Windows {
    fn platform(&self) -> Platform {
        Platform::Windows
    }

    /// With the switch: this is asked again right before every action.
    fn role(&mut self) -> Role {
        switched_role(&self.home)
    }

    fn now(&mut self) -> u64 {
        local::now()
    }

    fn boot(&mut self) -> u64 {
        api::boot().unwrap_or(0)
    }

    fn unit(&mut self, service: Service) -> Unit {
        if !self.may_repair() {
            return Unit::Unknown;
        }
        self.services.unit(service, Instant::now())
    }

    fn turn(&mut self, service: Service, _unit: Unit) -> Turn {
        if !self.may_repair() {
            return Turn::Unknown;
        }
        self.services.turn(service, Instant::now())
    }

    fn restart(&mut self, service: Service, _unit: Unit) -> RequestResult {
        // One step may restart several services, which takes time: the owner may have switched off.
        if !self.may_repair() || self.role() != Role::Primary {
            return RequestResult::Refused;
        }
        let home = &self.home;
        self.services
            .restart(service, &mut || switched_role(home) == Role::Primary)
    }

    fn settled(&mut self, service: Service) -> bool {
        local::settled(|| self.unit(service) == Unit::Passing)
    }

    fn has(&mut self, control: Control) -> bool {
        match control {
            Control::ServiceManager => self.may_repair(),
            Control::LockedMemory => self.is_resident,
            Control::MemoryPressure => self.pressure().is_some(),
            // Windows has no such priority. The manual start checks and guards in one go, and there is
            // no way to ask for the check alone.
            Control::MemoryPriority | Control::StartCheck | Control::LoadGuard => false,
            // Nothing here arms such a timer yet.
            Control::HardwareReset => false,
        }
    }

    fn pressure(&mut self) -> Option<Pressure> {
        let (all, free) = api::memory()?;
        Some(Pressure {
            low: low_pressure(all, free),
            at: self.now(),
        })
    }

    fn disk(&mut self) -> Readiness {
        match api::space(&self.home) {
            Some((all, free)) if self.may_repair() && all > 0 => {
                if local::is_full(all, free) {
                    Readiness::Failed
                } else {
                    Readiness::Passing
                }
            }
            _ => Readiness::Unknown,
        }
    }

    fn home(&mut self) -> (PathBuf, u32) {
        // Only for the caches, which are not deleted here.
        (self.home.clone(), u32::MAX)
    }

    fn model(&mut self) -> Readiness {
        if !self.may_repair() {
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
        local::finish_with(sample, is_locked(&self.locks), &mut self.rescue);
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
