//! `ragon automations enable`: keeps the scheduler loop alive on a machine that has no `ragon web`
//! (spec §4.2, AX7). Linux gets the `ragon-automations.service` systemd user unit, a Mac the
//! `ai.dreamference.ragon-automations` LaunchAgent; Windows is refused, because its Task Scheduler
//! task is registered only by the interactive installer or the desktop app, never from a command
//! that may be running over SSH (the task did not run when created that way).
//!
//! The plan is a pure value (files to write, commands to run), so every platform's plan is tested
//! on any machine; only [`System`] touches the host.

use std::path::{Path, PathBuf};

use ragon_automations_sched::service::{
    LAUNCHD_LABEL, ServiceSpec, SYSTEMD_UNIT_NAME, launchd_agent_plist, systemd_user_unit,
};

use crate::{Environment, Output};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Linux,
    Mac,
    Windows,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Mac
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

/// One command of a plan. `tolerate` marks a step whose failure is expected (unloading a unit that
/// is not loaded yet).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub argv: Vec<String>,
    pub tolerate: bool,
}

fn step(argv: &[&str], tolerate: bool) -> Step {
    Step { argv: argv.iter().map(|word| (*word).to_string()).collect(), tolerate }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// Files to write (path, text), parents created.
    pub files: Vec<(PathBuf, String)>,
    pub steps: Vec<Step>,
}

/// Where the service manager runs the loop from and what the plan needs to know of the machine.
#[derive(Clone, Debug)]
pub struct Target {
    pub platform: Platform,
    /// The program that runs the loop, an absolute path, and its arguments.
    pub serve_program: PathBuf,
    pub serve_args: Vec<String>,
    /// The account's numeric id (macOS `gui/<uid>`); `None` where there is none.
    pub uid: Option<u32>,
}

/// The plan for `platform`, or why there is none. Refuses a relative program path, so a unit never
/// depends on the directory `enable` was run from.
pub fn plan(env: &Environment, target: &Target) -> Result<Plan, String> {
    if !target.serve_program.is_absolute() {
        return Err("the scheduler program must be an absolute path".to_string());
    }
    let spec = |log_dir: String| ServiceSpec {
        program: target.serve_program.to_string_lossy().into_owned(),
        args: target.serve_args.clone(),
        codex_home: env.codex_home.to_string_lossy().into_owned(),
        home: env.home.to_string_lossy().into_owned(),
        account: None,
        log_dir,
    };
    match target.platform {
        Platform::Linux => {
            let unit = systemd_user_unit(&spec(String::new()))?;
            Ok(Plan {
                files: vec![(env.home.join(".config/systemd/user").join(SYSTEMD_UNIT_NAME), unit)],
                steps: vec![
                    step(&["systemctl", "--user", "daemon-reload"], false),
                    step(&["systemctl", "--user", "enable", "--now", SYSTEMD_UNIT_NAME], false),
                ],
            })
        }
        Platform::Mac => {
            let uid = target.uid.ok_or_else(|| "this account's numeric id is unknown".to_string())?;
            let log_dir = env.home.join("Library/Logs");
            let plist = launchd_agent_plist(&spec(log_dir.to_string_lossy().into_owned()));
            let path = env.home.join("Library/LaunchAgents").join(format!("{LAUNCHD_LABEL}.plist"));
            let domain = format!("gui/{uid}");
            let path_text = path.to_string_lossy().into_owned();
            Ok(Plan {
                files: vec![(path, plist)],
                steps: vec![
                    // A loaded agent is replaced, not duplicated: unload it first (it may not be loaded).
                    Step { argv: vec!["launchctl".into(), "bootout".into(), format!("{domain}/{LAUNCHD_LABEL}")], tolerate: true },
                    Step { argv: vec!["launchctl".into(), "bootstrap".into(), domain.clone(), path_text], tolerate: false },
                    Step { argv: vec!["launchctl".into(), "enable".into(), format!("{domain}/{LAUNCHD_LABEL}")], tolerate: false },
                ],
            })
        }
        Platform::Windows => Err(
            "On Windows the Task Scheduler task \"Ragon automations\" is registered by the Ragon installer or the desktop app, run at this computer; it is never created from a command that may run over SSH.".to_string(),
        ),
    }
}

/// What carries a plan out. Tests give it a recording stand-in.
pub trait System {
    /// Installs the definition atomically. Returns false if it already matched.
    fn install(&self, home: &Path, path: &Path, text: &str) -> Result<bool, String>;
    fn run(&self, argv: &[String]) -> Result<(), String>;
    /// Whether the account's user services stop when its last session ends.
    fn lingering_is_off(&self, _uid: u32) -> bool {
        false
    }
}

pub const LINGER_WARNING: &str = "Warning: lingering is off for this account, so the scheduler stops when its last session ends and starts again only at the next login. Run `loginctl enable-linger` to keep it running.";

/// Asks systemd. An answer that cannot be had is not "off".
pub fn lingering_is_off(uid: u32) -> bool {
    ragon_safegit::programs::given("loginctl")
        .and_then(|mut command| {
            command
                .args(["show-user", &uid.to_string(), "--property=Linger"])
                .stdin(std::process::Stdio::null())
                .output()
        })
        .is_ok_and(|out| out.status.success() && out.stdout.trim_ascii() == b"Linger=no")
}

/// The real machine.
pub struct Host;

impl System for Host {
    #[cfg(unix)]
    fn install(&self, home: &Path, path: &Path, text: &str) -> Result<bool, String> {
        install_definition(home, path, text).map_err(|error| format!("could not install {}: {error}", path.display()))
    }

    #[cfg(not(unix))]
    fn install(&self, _home: &Path, _path: &Path, _text: &str) -> Result<bool, String> {
        Err("unit installation requires a supported service manager".to_owned())
    }

    fn run(&self, argv: &[String]) -> Result<(), String> {
        let (program, args) = argv.split_first().ok_or_else(|| "empty command".to_string())?;
        let status = ragon_safegit::programs::given(program)
            .and_then(|mut command| command.args(args).stdin(std::process::Stdio::null()).status())
            .map_err(|err| format!("could not run {program}: {err}"))?;
        if status.success() { Ok(()) } else { Err(format!("`{}` failed ({status})", argv.join(" "))) }
    }

    fn lingering_is_off(&self, uid: u32) -> bool {
        lingering_is_off(uid)
    }
}

/// Unit files contain only the executable, paths and fixed service-manager directives.
#[cfg(unix)]
const MAX_UNIT_BYTES: usize = 64 * 1024;

#[cfg(unix)]
fn install_definition(home: &Path, path: &Path, text: &str) -> std::io::Result<bool> {
    use rustix::fs::{Mode, OFlags, mkdirat, openat};
    use rustix::io::Errno;
    use std::fs::File;
    use std::io::{Error, ErrorKind, Read};
    use std::path::Component;

    if text.len() > MAX_UNIT_BYTES {
        return Err(Error::new(ErrorKind::InvalidData, "service definition exceeds size limit"));
    }
    let invalid_path = || Error::new(ErrorKind::InvalidInput, "expected a unit path below the home directory");
    let relative = path.strip_prefix(home).map_err(|_| invalid_path())?;
    let name = relative.file_name().ok_or_else(invalid_path)?;
    let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let mut parent = File::open(home)?;
    for part in relative.parent().ok_or_else(invalid_path)?.components() {
        let Component::Normal(folder) = part else { return Err(invalid_path()) };
        let next = match openat(&parent, folder, dir_flags, Mode::empty()) {
            Err(Errno::NOENT) => {
                match mkdirat(&parent, folder, Mode::RWXU) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(err) => return Err(err.into()),
                }
                openat(&parent, folder, dir_flags, Mode::empty())?
            }
            result => result?,
        };
        parent = File::from(next);
    }
    let read = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    match openat(&parent, name, read, Mode::empty()) {
        Ok(fd) => {
            let existing = File::from(fd);
            if !existing.metadata()?.is_file() {
                return Err(Error::new(ErrorKind::InvalidData, "expected a regular unit file"));
            }
            let mut bytes = Vec::new();
            existing.take(MAX_UNIT_BYTES as u64 + 1).read_to_end(&mut bytes)?;
            if bytes.len() > MAX_UNIT_BYTES {
                return Err(Error::new(ErrorKind::InvalidData, "existing unit exceeds size limit"));
            }
            if bytes == text.as_bytes() {
                return Ok(false);
            }
        }
        Err(Errno::NOENT) => {}
        Err(err) => return Err(err.into()),
    }

    // Open, replace and clean up relative to the same pinned directory.
    let staging = format!(".ragon-unit-{:032x}.tmp", rand::random::<u128>());
    replace_unit(&parent, name, &staging, text)
}

#[cfg(unix)]
fn replace_unit(parent: &std::fs::File, name: &std::ffi::OsStr, staging: &str, text: &str) -> std::io::Result<bool> {
    use rustix::fs::{AtFlags, Mode, OFlags, openat, renameat, unlinkat};
    use std::io::Write;
    let create = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut file = std::fs::File::from(openat(parent, staging, create, Mode::RUSR | Mode::WUSR)?);
    let result = (|| {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        renameat(parent, staging, parent, name)?;
        Ok(true)
    })();
    if result.is_err() {
        let _ = unlinkat(parent, staging, AtFlags::empty());
    }
    result
}

/// Use the stable client launcher for a Mac LaunchAgent installed from a kept generation.
fn installed_serve() -> std::io::Result<(PathBuf, Vec<String>)> {
    let current = std::env::current_exe()?;
    let current = current.canonicalize().unwrap_or(current);
    if cfg!(target_os = "macos") {
        let launcher = ragon_update_rollback::machine::user_service_launcher(&current)
            .map_err(std::io::Error::other)?;
        if launcher != current {
            return Ok((launcher, vec!["automations".to_owned(), "serve".to_owned()]));
        }
    }
    Ok((current, vec!["serve".to_owned()]))
}

#[cfg(unix)]
pub fn current_uid() -> Option<u32> {
    // SAFETY: getuid has no preconditions and cannot fail.
    Some(unsafe { libc::getuid() })
}

#[cfg(not(unix))]
pub fn current_uid() -> Option<u32> {
    None
}

/// Carries out (or, with `dry_run`, only prints) the plan. Nothing is written when the plan cannot
/// be built, and a step that fails stops the rest: a half-enabled unit is reported, not hidden.
pub fn enable(env: &Environment, target: &Target, system: &dyn System, dry_run: bool) -> Output {
    let plan = match plan(env, target) {
        Ok(plan) => plan,
        Err(why) => return Output::err(1, format!("ragon automations enable: {why}\n")),
    };
    // The account has one scheduler, and it is the one of `~/.ragon`.
    if !dry_run && !ragon_automations_sched::host::is_owner_home(&env.codex_home, &env.home) {
        return Output::err(
            1,
            "ragon automations enable: nothing was enabled: CODEX_HOME names another folder than your own .ragon, and the scheduler belongs to your own. Run `ragon automations enable` without CODEX_HOME.\n".to_string(),
        );
    }
    let mut out = String::new();
    for (path, text) in &plan.files {
        if dry_run {
            out.push_str(&format!("would write {}\n{text}\n", path.display()));
        } else {
            match system.install(&env.home, path, text) {
                Ok(true) => out.push_str(&format!("wrote {}\n", path.display())),
                Ok(false) => out.push_str(&format!("{} is already as it should be\n", path.display())),
                Err(why) => return Output::err(1, format!("ragon automations enable: {why}\n")),
            }
        }
    }
    for step in &plan.steps {
        if dry_run {
            out.push_str(&format!("would run {}\n", step.argv.join(" ")));
        } else if let Err(why) = system.run(&step.argv)
            && !step.tolerate
        {
            return Output { stdout: out, stderr: format!("ragon automations enable: {why}\n"), exit_code: 1 };
        }
    }
    if !dry_run {
        out.push_str("The scheduler is enabled. `ragon automations doctor` shows the age of its last tick.\n");
        if target.platform == Platform::Linux && target.uid.is_some_and(|uid| system.lingering_is_off(uid)) {
            out.push_str(&format!("{LINGER_WARNING}\n"));
        }
    }
    Output::ok(out)
}

/// The command: this machine's platform, program and account.
pub fn run(env: &Environment, dry_run: bool) -> Output {
    if !ragon_automations_sched::service::wave2_enabled(&env.codex_home) {
        let off = ragon_automations_sched::service::WAVE2_OFF;
        return Output::err(1, format!("ragon automations enable: {off}\n"));
    }
    let (serve_program, serve_args) = match installed_serve() {
        Ok(found) => found,
        Err(why) => return Output::err(1, format!("ragon automations enable: this program's own path is unknown: {why}\n")),
    };
    enable(env, &Target { platform: Platform::current(), serve_program, serve_args, uid: current_uid() }, &Host, dry_run)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn a_staging_collision_changes_neither_the_entry_nor_the_unit() {
        let home = tempfile::tempdir().unwrap();
        let parent = std::fs::File::open(home.path()).unwrap();
        let staged = home.path().join("stage");
        std::fs::write(&staged, "existing").unwrap();
        let unit = home.path().join("unit");
        std::fs::write(&unit, "old").unwrap();
        let result = replace_unit(&parent, unit.file_name().unwrap(), "stage", "new");
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(staged).unwrap(), b"existing");
        assert_eq!(std::fs::read(unit).unwrap(), b"old");
    }
}
