//! The watchdog's own native service (tracker #195): systemd, launchd and Windows SCM definitions,
//! and the ordered steps that install and remove them. Nothing here touches the machine itself:
//! [`Host`] does. The program's own `install` and `uninstall` call this.
//!
//! What a definition cannot promise is left to the running watchdog, which must lock its memory
//! and report what is missing (spec W1): launchd has no setting for the kernel's memory-pressure
//! priority, and Windows takes a working-set minimum from the process, not from the SCM.

use crate::{Role, Settings};
use std::io;

/// Spec W1: the fixed ceiling, and the amount kept resident.
pub const MEMORY_BYTES: u64 = 16 * 1024 * 1024;
pub const RESTART_DELAY_S: u32 = 5;
/// systemd ends and restarts a watchdog that says nothing for this long. Longer than the slowest
/// single restart and the wait after it.
pub const HANG_LIMIT_S: u32 = 300;

/// Root's own copy of the program on Linux and on a Mac: the node's account can write the release's.
pub const PROGRAM: &str = "/usr/local/lib/ragon/ragon-primary-watchdog";

pub const SYSTEMD_UNIT: &str = "ragon-primary-watchdog.service";
/// A slice directly under the root (a dash would nest it): `MemoryMin` protects only up to what
/// every parent grants, and system.slice grants nothing.
pub const SYSTEMD_SLICE: &str = "ragonwatchdog.slice";
pub const LAUNCHD_LABEL: &str = "ai.dreamference.ragon-primary-watchdog";
/// The watchdog's own folder on a Mac: its key, the recipients and the record of its repairs.
pub const MAC_FOLDER: &str = "/Library/Application Support/ragon-primary-watchdog";
pub const WINDOWS_SERVICE: &str = "ragon-primary-watchdog";

/// Administrators keep full control; everyone else, service accounts included, may only query.
/// LocalSystem, the watchdog's own account, keeps the SCM's default rights.
const WINDOWS_SDDL: &str = "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)\
(A;;CCLCSWLOCRRC;;;IU)(A;;CCLCSWLOCRRC;;;SU)";
/// What the process may use: a larger working set, a restart of the computer, and folder traversal.
const WINDOWS_PRIVILEGES: &str =
    "SeIncreaseWorkingSetPrivilege/SeShutdownPrivilege/SeChangeNotifyPrivilege";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Linux,
    MacOs,
    Windows,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    /// Create a root-owned file, mode 0644. An existing file is an error, never replaced.
    Create {
        path: String,
        text: String,
    },
    Remove {
        path: String,
    },
    /// A program and its arguments, without a shell. A non-zero exit is an error.
    Run(Vec<String>),
}

/// One install step and what takes it back.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Step {
    apply: Option<Operation>,
    undo: Option<Operation>,
}

/// The privileged machine. Tests use a recording stand-in.
pub trait Host {
    fn exists(&self, path: &str) -> bool;
    fn perform(&mut self, operation: &Operation) -> io::Result<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Installed {
    /// The switch is off, or this is not the confirmed primary: nothing was touched.
    Nothing,
    Service,
}

/// Installs and starts the service. A failed step takes back the steps before it, so an existing
/// watchdog of the same name is left alone.
///
/// # Errors
/// The executable is missing or not in a protected folder, or a step failed.
pub fn install(
    settings: Settings,
    role: Role,
    platform: Platform,
    executable: &str,
    host: &mut impl Host,
) -> io::Result<Installed> {
    if !settings.primary_watchdog || role != Role::Primary {
        return Ok(Installed::Nothing);
    }
    let steps = steps(platform, executable)?;
    if !host.exists(executable) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{executable} is not installed"),
        ));
    }
    for (index, step) in steps.iter().enumerate() {
        let Some(operation) = &step.apply else {
            continue;
        };
        if let Err(error) = host.perform(operation) {
            if let Err(left) = take_back(&steps[..index], host) {
                return Err(io::Error::other(format!(
                    "{error}; clean-up failed: {left}"
                )));
            }
            return Err(error);
        }
    }
    Ok(Installed::Service)
}

/// Stops and removes the service, whatever the switch says now.
///
/// # Errors
/// The first step that failed; the later ones ran all the same.
pub fn uninstall(platform: Platform, executable: &str, host: &mut impl Host) -> io::Result<()> {
    take_back(&steps(platform, executable)?, host)
}

/// The fixed command behind [`crate::Action::SoftwareReboot`].
pub fn software_reboot_command(platform: Platform) -> &'static [&'static str] {
    match platform {
        Platform::Linux => &["/usr/bin/systemctl", "reboot"],
        Platform::MacOs => &["/sbin/shutdown", "-r", "now"],
        Platform::Windows => &["shutdown.exe", "/r", "/t", "0"],
    }
}

fn take_back(steps: &[Step], host: &mut impl Host) -> io::Result<()> {
    let mut first = Ok(());
    for operation in steps.iter().rev().filter_map(|step| step.undo.as_ref()) {
        let done = host.perform(operation);
        if first.is_ok() {
            first = done;
        }
    }
    first
}

fn steps(platform: Platform, executable: &str) -> io::Result<Vec<Step>> {
    if !is_protected(platform, executable) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{executable:?} is not in a folder only administrators can change"),
        ));
    }
    Ok(match platform {
        Platform::Linux => {
            let unit = format!("/etc/systemd/system/{SYSTEMD_UNIT}");
            vec![
                // Last on the way back: systemd forgets the removed files.
                step(None, Some(run(&["systemctl", "daemon-reload"]))),
                file(
                    format!("/etc/systemd/system/{SYSTEMD_SLICE}"),
                    systemd_slice(),
                ),
                file(unit, systemd_unit(executable)),
                step(Some(run(&["systemctl", "daemon-reload"])), None),
                step(
                    Some(run(&["systemctl", "enable", SYSTEMD_UNIT])),
                    Some(run(&["systemctl", "disable", "--now", SYSTEMD_UNIT])),
                ),
                step(Some(run(&["systemctl", "start", SYSTEMD_UNIT])), None),
            ]
        }
        Platform::MacOs => {
            let plist = format!("/Library/LaunchDaemons/{LAUNCHD_LABEL}.plist");
            let target = format!("system/{LAUNCHD_LABEL}");
            vec![
                file(plist.clone(), launchd_plist(executable)),
                step(Some(run(&["launchctl", "enable", &target])), None),
                step(
                    Some(run(&["launchctl", "bootstrap", "system", &plist])),
                    Some(run(&["launchctl", "bootout", &target])),
                ),
            ]
        }
        Platform::Windows => windows_steps(executable),
    })
}

fn step(apply: Option<Operation>, undo: Option<Operation>) -> Step {
    Step { apply, undo }
}

fn file(path: String, text: String) -> Step {
    step(
        Some(Operation::Create {
            path: path.clone(),
            text,
        }),
        Some(Operation::Remove { path }),
    )
}

fn run(command: &[&str]) -> Operation {
    Operation::Run(command.iter().map(|part| (*part).to_owned()).collect())
}

/// Plain characters only, so no definition needs escaping, below a folder that ordinary users
/// and the repaired services cannot write.
fn is_protected(platform: Platform, executable: &str) -> bool {
    let (separator, rest) = match platform {
        Platform::Linux | Platform::MacOs => ('/', executable.strip_prefix("/usr/local/lib/")),
        Platform::Windows => {
            let mut letters = executable.chars();
            let drive = letters
                .next()
                .is_some_and(|letter| letter.is_ascii_alphabetic());
            let rest = letters.as_str().strip_prefix(":\\Program Files\\");
            ('\\', rest.filter(|_| drive))
        }
    };
    rest.is_some_and(|rest| {
        rest.split(separator).all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || " ._-".contains(c))
        })
    })
}

fn systemd_slice() -> String {
    format!(
        "[Unit]\nDescription=Memory kept for the Ragon primary watchdog\n\n\
         [Slice]\nMemoryMin={MEMORY_BYTES}\n"
    )
}

/// No dependency on, or ordering with, any other Ragon unit: stopping one never stops this one.
fn systemd_unit(executable: &str) -> String {
    format!(
        "[Unit]\nDescription=Ragon primary watchdog\nStartLimitIntervalSec=0\n\n\
         [Service]\n\
         SyslogIdentifier=ragon-primary-watchdog\n\
         EnvironmentFile=-/etc/dreamference/log.env\n\
         LogExtraFields=RAGON_COMPONENT=primary-watchdog\n\
         LogRateLimitIntervalSec=30s\nLogRateLimitBurst=20000\n\
         LimitCORE=0\n\
         Type=exec\nExecStart=\"{executable}\" run\n\
         Restart=always\nRestartSec={RESTART_DELAY_S}\n\
         WatchdogSec={HANG_LIMIT_S}\nNotifyAccess=main\n\
         Slice={SYSTEMD_SLICE}\n\
         MemoryMin={MEMORY_BYTES}\nMemoryMax={MEMORY_BYTES}\nMemorySwapMax=0\n\
         LimitMEMLOCK={MEMORY_BYTES}\n\
         OOMScoreAdjust=-1000\nManagedOOMPreference=omit\n\
         StateDirectory=ragon-primary-watchdog\nStateDirectoryMode=0700\n\n\
         [Install]\nWantedBy=multi-user.target\n"
    )
}

/// `KeepAlive` true, not the node's restart-after-failure: a clean exit is restarted as well.
fn launchd_plist(executable: &str) -> String {
    let limits = format!(
        "<dict>\n\t\t<key>MemoryLock</key>\n\t\t<integer>{MEMORY_BYTES}</integer>\n\
         \t\t<key>ResidentSetSize</key>\n\t\t<integer>{MEMORY_BYTES}</integer>\n\t</dict>"
    );
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         \t<key>Label</key>\n\t<string>{LAUNCHD_LABEL}</string>\n\
         \t<key>ProgramArguments</key>\n\t<array>\n\
         \t\t<string>{executable}</string>\n\t\t<string>run</string>\n\t</array>\n\
         \t<key>UserName</key>\n\t<string>root</string>\n\
         \t<key>RunAtLoad</key>\n\t<true/>\n\
         \t<key>KeepAlive</key>\n\t<true/>\n\
         \t<key>ThrottleInterval</key>\n\t<integer>{RESTART_DELAY_S}</integer>\n\
         \t<key>ProcessType</key>\n\t<string>Interactive</string>\n\
         \t<key>EnablePressuredExit</key>\n\t<false/>\n\
         \t<key>SoftResourceLimits</key>\n\t{limits}\n\
         \t<key>HardResourceLimits</key>\n\t{limits}\n\
         </dict>\n</plist>\n"
    )
}

/// `sc.exe` wants each `name=` and its value as two arguments. The SCM repeats the last failure
/// action for every later failure; `failureflag` extends them to an exit with an error code.
fn windows_steps(executable: &str) -> Vec<Step> {
    let delay = RESTART_DELAY_S * 1000;
    let command_line = format!("\"{executable}\" run");
    let actions = format!("restart/{delay}/restart/{delay}/restart/{delay}");
    let sc = |arguments: &[&str]| run(&[&["sc.exe"][..], arguments].concat());
    vec![
        step(
            Some(sc(&[
                "create",
                WINDOWS_SERVICE,
                "type=",
                "own",
                "start=",
                "auto",
                "error=",
                "normal",
                "obj=",
                "LocalSystem",
                "binPath=",
                &command_line,
            ])),
            Some(sc(&["delete", WINDOWS_SERVICE])),
        ),
        step(Some(sc(&["sdset", WINDOWS_SERVICE, WINDOWS_SDDL])), None),
        step(
            Some(sc(&[
                "failure",
                WINDOWS_SERVICE,
                "reset=",
                "86400",
                "actions=",
                &actions,
            ])),
            None,
        ),
        step(Some(sc(&["failureflag", WINDOWS_SERVICE, "1"])), None),
        step(
            Some(sc(&["privs", WINDOWS_SERVICE, WINDOWS_PRIVILEGES])),
            None,
        ),
        step(
            Some(sc(&["start", WINDOWS_SERVICE])),
            Some(sc(&["stop", WINDOWS_SERVICE])),
        ),
    ]
}

#[cfg(test)]
mod tests;
