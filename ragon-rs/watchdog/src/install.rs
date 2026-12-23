//! `install` and `uninstall` of the program on Linux (tracker #200): the root's copy, and the service
//! that runs it (`service`). The copy is needed because the node's account can write the release's
//! program, and the service runs as root.

use crate::child;
use crate::service::{self, Host, Operation, PROGRAM, Platform, SYSTEMD_SLICE, SYSTEMD_UNIT};
use crate::{Role, Settings};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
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
            // `disable` refuses a unit whose file is gone, which an install that was cut off leaves.
            Operation::Run(command)
                if command.iter().any(|word| word == "disable") && !self.exists(&unit_file()) =>
            {
                systemctl_stop()
            }
            Operation::Run(command) => match child::run(command, LIMIT) {
                Some((0, _)) => Ok(()),
                _ => Err(io::Error::other(format!("{} failed", command.join(" ")))),
            },
        }
    }
}

fn unit_file() -> String {
    format!("/etc/systemd/system/{SYSTEMD_UNIT}")
}

/// A service that systemd does not know (5) is stopped.
fn systemctl_stop() -> io::Result<()> {
    let command = ["systemctl", "stop", SYSTEMD_UNIT].map(String::from);
    match child::run(&command, LIMIT) {
        Some((0 | 5, _)) => Ok(()),
        _ => Err(io::Error::other(format!("{} failed", command.join(" ")))),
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
    let program = Path::new(PROGRAM);
    copy_to(program)?;
    let done = remove_service().and_then(|()| {
        service::install(settings, role, Platform::Linux, PROGRAM, &mut System).map(|_| ())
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

/// Either file is enough: an earlier removal may have stopped halfway.
fn remove_service() -> io::Result<()> {
    let files = [SYSTEMD_UNIT, SYSTEMD_SLICE].map(|name| format!("/etc/systemd/system/{name}"));
    if files.iter().any(|file| System.exists(file)) {
        service::uninstall(Platform::Linux, PROGRAM, &mut System)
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
    let found = fs::symlink_metadata(folder)?;
    if found.is_dir() && found.uid() == 0 && found.mode() & 0o022 == 0 {
        Ok(())
    } else {
        let folder = folder.display();
        Err(refused(&format!("another account can change {folder}")))
    }
}

/// Copy the running program, whole or not at all, into a folder that only root can change.
fn copy_to(program: &Path) -> io::Result<()> {
    let folder = program
        .parent()
        .ok_or_else(|| refused("the program has no folder"))?;
    // From the root down, so that nothing is made below a folder that is refused.
    let above: Vec<_> = folder.ancestors().skip(1).collect();
    above.into_iter().rev().try_for_each(only_roots)?;
    match DirBuilder::new().mode(0o755).create(folder) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    only_roots(folder)?;
    let new = program.with_extension("new");
    gone(fs::remove_file(&new))?;
    let copied = io::copy(&mut File::open("/proc/self/exe")?, &mut {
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
