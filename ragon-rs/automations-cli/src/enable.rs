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
    /// The scheduler program (`ragon-automations-serve`), an absolute path.
    pub serve_program: PathBuf,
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
        args: Vec::new(),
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
    fn read(&self, path: &Path) -> Option<String>;
    fn write(&self, path: &Path, text: &str) -> Result<(), String>;
    fn run(&self, argv: &[String]) -> Result<(), String>;
}

/// The real machine.
pub struct Host;

impl System for Host {
    fn read(&self, path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn write(&self, path: &Path, text: &str) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| format!("could not create {}: {err}", parent.display()))?;
        }
        std::fs::write(path, text).map_err(|err| format!("could not write {}: {err}", path.display()))
    }

    fn run(&self, argv: &[String]) -> Result<(), String> {
        let (program, args) = argv.split_first().ok_or_else(|| "empty command".to_string())?;
        let status = std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .status()
            .map_err(|err| format!("could not run {program}: {err}"))?;
        if status.success() { Ok(()) } else { Err(format!("`{}` failed ({status})", argv.join(" "))) }
    }
}

/// The scheduler program beside this program, or the one `RAGON_AUTOMATIONS_SERVE` names.
pub fn find_serve_program() -> Option<PathBuf> {
    let name = if cfg!(windows) { "ragon-automations-serve.exe" } else { "ragon-automations-serve" };
    if let Some(explicit) = std::env::var_os("RAGON_AUTOMATIONS_SERVE").filter(|value| !value.is_empty()) {
        let path = PathBuf::from(explicit);
        return (path.is_absolute() && path.is_file()).then_some(path);
    }
    let current = std::env::current_exe().ok()?;
    let beside = current.canonicalize().unwrap_or(current).with_file_name(name);
    beside.is_file().then_some(beside)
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
    let mut out = String::new();
    for (path, text) in &plan.files {
        if dry_run {
            out.push_str(&format!("would write {}\n{text}\n", path.display()));
        } else if system.read(path).as_deref() == Some(text.as_str()) {
            out.push_str(&format!("{} is already as it should be\n", path.display()));
        } else if let Err(why) = system.write(path, text) {
            return Output::err(1, format!("ragon automations enable: {why}\n"));
        } else {
            out.push_str(&format!("wrote {}\n", path.display()));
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
    }
    Output::ok(out)
}

/// The command: this machine's platform, program and account.
pub fn run(env: &Environment, dry_run: bool) -> Output {
    let Some(serve_program) = find_serve_program() else {
        return Output::err(1, "ragon automations enable: `ragon-automations-serve` is not installed beside this program (set RAGON_AUTOMATIONS_SERVE to its absolute path)\n");
    };
    enable(env, &Target { platform: Platform::current(), serve_program, uid: current_uid() }, &Host, dry_run)
}
