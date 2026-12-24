//! `install` and `uninstall` of the program on Linux and on a Mac (tracker #200): the root's copy, and the service
//! that runs it (`service`). The copy is needed because the node's account can write the release's
//! program, and the service runs as root.

use crate::child;
use crate::local::is_roots;
use crate::service::{self, Host, Operation, PROGRAM};
use crate::{Role, Settings};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// `systemctl disable --now` waits for the program's step in hand to end.
const LIMIT: Duration = Duration::from_secs(120);

struct System;

impl Host for System {
    fn exists(&self, path: &str) -> bool {
        fs::symlink_metadata(path).is_ok_and(|file| file.is_file())
    }

    fn perform(&mut self, operation: &Operation) -> io::Result<()> {
        match operation {
            Operation::Create { path, text } => create(Path::new(path), text.as_bytes(), 0o644),
            Operation::Remove { path } => gone(fs::remove_file(path)),
            Operation::Run(command)
                if command.iter().any(|word| STOPS.contains(&word.as_str())) =>
            {
                manager::stop(command)
            }
            Operation::Run(command) => match child::run(command, LIMIT) {
                Some((0, _)) => Ok(()),
                _ => Err(failed(command)),
            },
        }
    }
}

/// The steps on the way back that must also work after an install that was cut off.
const STOPS: [&str; 2] = ["disable", "bootout"];

fn failed(command: &[String]) -> io::Error {
    io::Error::other(format!("{} failed", command.join(" ")))
}

#[cfg(target_os = "linux")]
mod manager {
    use super::{Host, LIMIT, System, child, failed};
    use crate::service::{Platform, SYSTEMD_SLICE, SYSTEMD_UNIT};
    use std::io;

    pub const PLATFORM: Platform = Platform::Linux;

    /// Either file is enough: an earlier removal may have stopped halfway.
    pub fn is_there() -> bool {
        [SYSTEMD_UNIT, SYSTEMD_SLICE]
            .iter()
            .any(|name| System.exists(&format!("/etc/systemd/system/{name}")))
    }

    /// `disable` refuses a unit whose file is gone, and a service that systemd does not know (5) is
    /// stopped.
    pub fn stop(command: &[String]) -> io::Result<()> {
        if System.exists(&format!("/etc/systemd/system/{SYSTEMD_UNIT}")) {
            return match child::run(command, LIMIT) {
                Some((0, _)) => Ok(()),
                _ => Err(failed(command)),
            };
        }
        let command = ["systemctl", "stop", SYSTEMD_UNIT].map(String::from);
        match child::run(&command, LIMIT) {
            Some((0 | 5, _)) => Ok(()),
            _ => Err(failed(&command)),
        }
    }
}

#[cfg(target_os = "macos")]
mod manager {
    use super::{Host, LIMIT, System, child, failed};
    use crate::launchd::NOT_LOADED;
    use crate::service::{LAUNCHD_LABEL, Platform};
    use std::io;
    use std::time::Instant;

    pub const PLATFORM: Platform = Platform::MacOs;
    /// Where launchd reads its services.
    pub const FOLDER: &str = "/Library/LaunchDaemons";

    /// Whether launchd has the service, or `None` without an answer.
    fn is_loaded() -> Option<bool> {
        let command = ["launchctl", "print", &format!("system/{LAUNCHD_LABEL}")].map(String::from);
        match child::run(&command, LIMIT)? {
            (0, _) => Some(true),
            (NOT_LOADED, _) => Some(false),
            _ => None,
        }
    }

    /// Either is enough: an earlier removal may have stopped halfway.
    pub fn is_there() -> bool {
        System.exists(&format!("/Library/LaunchDaemons/{LAUNCHD_LABEL}.plist"))
            || is_loaded() != Some(false)
    }

    /// `bootout` may answer before the service is gone, and launchd refuses to load it again until then.
    pub fn stop(command: &[String]) -> io::Result<()> {
        if is_loaded() == Some(false) {
            return Ok(());
        }
        let end = Instant::now() + LIMIT;
        let _ = child::run(command, LIMIT);
        while is_loaded() != Some(false) {
            if Instant::now() >= end {
                return Err(failed(command));
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        Ok(())
    }
}

/// Install the running program and its service, or put them in place of the ones of an older release.
///
/// # Errors
/// The switch is off, this is not the primary, or a step failed. No service is left then.
pub fn install(settings: Settings, role: Role) -> io::Result<()> {
    require_root()?;
    if !settings.primary_watchdog {
        return Err(refused(
            "the switch primary_watchdog is off, so nothing was installed",
        ));
    }
    if role != Role::Primary {
        return Err(refused(
            "this node is not the primary, so nothing was installed",
        ));
    }
    // Who can write there can put another service in the place of this one.
    #[cfg(target_os = "macos")]
    for folder in Path::new(manager::FOLDER).ancestors() {
        only_roots(folder)?;
    }
    let program = Path::new(PROGRAM);
    copy_to(program)?;
    let done = remove_service().and_then(|()| {
        service::install(settings, role, manager::PLATFORM, PROGRAM, &mut System).map(|_| ())
    });
    if done.is_err() {
        let _ = remove_program(program);
    }
    done
}

/// Remove the service and the program, whatever the switch says; with `folder` the watchdog's own
/// folder too. All of it is tried, and the first failure is reported.
///
/// # Errors
/// Something could not be removed.
pub fn uninstall(folder: Option<&Path>) -> io::Result<()> {
    require_root()?;
    let service = remove_service();
    let program = remove_program(Path::new(PROGRAM));
    let folder = folder.map_or(Ok(()), |folder| gone(fs::remove_dir_all(folder)));
    service.and(program).and(folder)
}

fn require_root() -> io::Result<()> {
    if rustix::process::geteuid().is_root() {
        Ok(())
    } else {
        Err(refused("only root can do this: run it with sudo"))
    }
}

fn refused(reason: &str) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, reason)
}

fn gone(done: io::Result<()>) -> io::Result<()> {
    done.or_else(|error| {
        (error.kind() == ErrorKind::NotFound)
            .then_some(())
            .ok_or(error)
    })
}

fn create(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)?;
    // Whatever root's umask is: systemd and the account read it.
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn remove_service() -> io::Result<()> {
    if manager::is_there() {
        service::uninstall(manager::PLATFORM, PROGRAM, &mut System)
    } else {
        Ok(())
    }
}

/// The folder goes only when nothing else of Ragon's is in it.
fn remove_program(program: &Path) -> io::Result<()> {
    gone(fs::remove_file(program))?;
    if let Some(folder) = program.parent() {
        let _ = fs::remove_dir(folder);
    }
    Ok(())
}

fn only_roots(folder: &Path) -> io::Result<()> {
    if fs::symlink_metadata(folder)?.is_dir() && is_roots(folder) {
        Ok(())
    } else {
        let folder = folder.display();
        Err(refused(&format!("another account can change {folder}")))
    }
}

/// Linux names it even after an update has replaced its file.
fn running() -> io::Result<PathBuf> {
    if cfg!(target_os = "linux") {
        Ok("/proc/self/exe".into())
    } else {
        std::env::current_exe()
    }
}

/// Copy the running program, whole or not at all, into a folder that only root can change.
fn copy_to(program: &Path) -> io::Result<()> {
    let folder = program
        .parent()
        .ok_or_else(|| refused("the program has no folder"))?;
    // From the root down, so that nothing is made below a folder that is refused. A new Mac has no
    // `/usr/local/lib` yet.
    let mut parts: Vec<_> = folder.ancestors().collect();
    parts.reverse();
    for part in parts {
        match DirBuilder::new().mode(0o755).create(part) {
            Ok(()) => fs::set_permissions(part, fs::Permissions::from_mode(0o755))?,
            // macOS says that the root is a folder.
            Err(_) if part.is_dir() => {}
            Err(error) => return Err(error),
        }
        only_roots(part)?;
    }
    let new = program.with_extension("new");
    gone(fs::remove_file(&new))?;
    let copied = io::copy(&mut File::open(running()?)?, &mut {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o755)
            .open(&new)?
    })
    .and_then(|_| {
        fs::set_permissions(&new, fs::Permissions::from_mode(0o755))?;
        File::open(&new)?.sync_all()?;
        fs::rename(&new, program)
    });
    if copied.is_err() {
        let _ = fs::remove_file(&new);
    }
    copied
}
