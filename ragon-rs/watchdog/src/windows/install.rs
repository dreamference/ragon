//! `install` and `uninstall` on Windows (tracker #200): the administrators' copy of the program, and the
//! service that runs it ([`service`]). The copy is needed because an ordinary account can write the
//! client's program, and the service runs as the system.

use super::access::Closed;
use super::api::{self, Known};
use super::child;
use super::scm;
use crate::service::{self, Host, Operation, Platform, WINDOWS_SERVICE};
use crate::{Role, Settings};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(60);
/// Administrators and the system own it; users may read and start what is in it.
const READABLE: &str = "O:BAG:BAD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";
/// Administrators and the system own it, and nobody else can open it.
const PRIVATE: &str = "O:BAG:BAD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

/// The watchdog's own folder. Beside Ragon's others: the node's installer sets the rights of
/// everything in `C:\ProgramData\Ragon`.
pub fn state() -> io::Result<PathBuf> {
    Ok(api::known(Known::Data)?.join("Ragon-Primary-Watchdog"))
}

/// Where `install` puts the program. Outside of `C:\Program Files\Ragon`, whose programs change with
/// every update.
///
/// # Errors
/// Windows does not say where its own folder is.
pub fn program() -> io::Result<PathBuf> {
    let folder = api::known(Known::Programs)?.join("Ragon-Primary-Watchdog");
    Ok(folder.join("ragon-primary-watchdog.exe"))
}

/// Create the watchdog's own folder, or refuse one that another account can open.
pub fn protect(folder: &Path) -> io::Result<()> {
    require_administrator()?;
    api::create_folder(folder, PRIVATE)?;
    check(folder)
}

/// Before anything is read from the folder or written into it.
pub fn check(folder: &Path) -> io::Result<()> {
    require_administrator()?;
    if !folder.try_exists()? {
        return Err(io::Error::new(
            ErrorKind::NotFound,
            "the watchdog is not set up: run its `setup` first",
        ));
    }
    if folder.is_dir() && api::is_closed(folder, Closed::Open) {
        Ok(())
    } else {
        Err(refused("another account can open the watchdog's folder"))
    }
}

fn require_administrator() -> io::Result<()> {
    if api::is_administrator() {
        Ok(())
    } else {
        Err(refused(
            "only an administrator can do this: run it in a terminal that was started as administrator",
        ))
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

struct System;

impl Host for System {
    fn exists(&self, path: &str) -> bool {
        fs::symlink_metadata(path).is_ok_and(|file| file.is_file())
    }

    fn perform(&mut self, operation: &Operation) -> io::Result<()> {
        let Operation::Run(command) = operation else {
            return Err(ErrorKind::Unsupported.into());
        };
        match command.get(1).map(String::as_str) {
            // `sc.exe` returns before the program has ended, and refuses to stop what has stopped.
            Some("stop") => api::stop(WINDOWS_SERVICE, LIMIT),
            Some("delete") if !api::is_there(WINDOWS_SERVICE)? => Ok(()),
            Some("delete") => {
                sc(command)?;
                // No new service can have the name before the old one is gone.
                let end = Instant::now() + LIMIT;
                while api::is_there(WINDOWS_SERVICE)? {
                    if Instant::now() >= end {
                        return Err(io::Error::other(
                            "the old service is still open in another program",
                        ));
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                Ok(())
            }
            Some("start") => {
                sc(command)?;
                if api::is_up(WINDOWS_SERVICE, LIMIT)? {
                    Ok(())
                } else {
                    Err(io::Error::other("the service did not come up"))
                }
            }
            _ => sc(command),
        }
    }
}

fn sc(command: &[String]) -> io::Result<()> {
    let program = api::known(Known::System)?.join("sc.exe");
    let mut line = command.to_vec();
    if let Some(first) = line.first_mut() {
        *first = program.to_string_lossy().into_owned();
    }
    match child::run(&line, LIMIT) {
        Some((0, _)) => Ok(()),
        _ => Err(io::Error::other(format!("{} failed", command.join(" ")))),
    }
}

/// Install the running program and its service, or put them in place of the ones of an older release.
///
/// # Errors
/// The switch is off, this is not the primary, or a step failed. No service is left then.
pub fn install(settings: Settings, role: Role) -> io::Result<()> {
    require_administrator()?;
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
    let program = program()?;
    let name = program.to_string_lossy().into_owned();
    let new = copy_beside(&program)?;
    let done = remove_service(&name)
        .and_then(|()| new.as_ref().map_or(Ok(()), |new| replace(new, &program)))
        .and_then(|()| {
            service::install(settings, role, Platform::Windows, &name, &mut System).map(|_| ())
        });
    if done.is_err() {
        let _ = remove_program(&program);
    }
    done
}

/// Remove the service and the program, whatever the switch says; with `folder` the watchdog's own
/// folder too. All of it is tried, and the first failure is reported.
///
/// # Errors
/// Something could not be removed.
pub fn uninstall(folder: Option<&Path>) -> io::Result<()> {
    require_administrator()?;
    let program = program()?;
    let service = remove_service(&program.to_string_lossy());
    let program = remove_program(&program);
    let folder = folder.map_or(Ok(()), |folder| gone(fs::remove_dir_all(folder)));
    service.and(program).and(folder)
}

/// A service of the watchdog's name that runs another program is not Ragon's, and stays (tracker #2248).
fn remove_service(program: &str) -> io::Result<()> {
    let Some(shown) = api::show(WINDOWS_SERVICE)
        .ok_or_else(|| refused("the watchdog's service cannot be read, so it stays"))?
    else {
        return Ok(());
    };
    if !scm::runs(&shown.command, program) {
        let command = shown.command;
        return Err(refused(&format!(
            "the service {WINDOWS_SERVICE} runs another program and stays: {command}"
        )));
    }
    service::uninstall(Platform::Windows, program, &mut System)
}

/// The folder goes only when nothing else is in it. Windows keeps the program that runs right now, so
/// that one gets out of the way of the next install and goes when the computer starts again.
fn remove_program(program: &Path) -> io::Result<()> {
    let folder = program.parent().ok_or(ErrorKind::InvalidInput)?;
    let old = program.with_extension("old");
    let _ = fs::remove_file(&old);
    gone(fs::remove_file(program.with_extension("new")))?;
    if is_running(program)? {
        fs::rename(program, &old)?;
        api::remove_at_start(&old)?;
        return api::remove_at_start(folder);
    }
    gone(fs::remove_file(program))?;
    let _ = fs::remove_dir(folder);
    Ok(())
}

fn is_running(program: &Path) -> io::Result<bool> {
    let running = std::env::current_exe()?;
    Ok(running
        .as_os_str()
        .eq_ignore_ascii_case(program.as_os_str()))
}

/// The service has stopped, but its program may need a moment to end, and Windows keeps its file until
/// then.
fn replace(new: &Path, program: &Path) -> io::Result<()> {
    let end = Instant::now() + LIMIT;
    loop {
        match fs::rename(new, program) {
            Err(error) if error.kind() == ErrorKind::PermissionDenied && Instant::now() < end => {
                thread::sleep(Duration::from_millis(100));
            }
            renamed => return renamed,
        }
    }
}

/// Copy the running program into a folder that only administrators can change, under another name.
/// `None` when the installed one itself is running.
fn copy_beside(program: &Path) -> io::Result<Option<PathBuf>> {
    let folder = program
        .parent()
        .ok_or_else(|| refused("the program has no folder"))?;
    api::create_folder(folder, READABLE)?;
    if !folder.is_dir() || !api::is_closed(folder, Closed::Write) {
        let folder = folder.display();
        return Err(refused(&format!("another account can change {folder}")));
    }
    if is_running(program)? {
        return Ok(None);
    }
    let new = program.with_extension("new");
    gone(fs::remove_file(&new))?;
    let copied = fs::copy(std::env::current_exe()?, &new)
        .and_then(|_| fs::OpenOptions::new().write(true).open(&new)?.sync_all());
    match copied {
        Ok(()) => Ok(Some(new)),
        Err(error) => {
            let _ = fs::remove_file(&new);
            Err(error)
        }
    }
}
