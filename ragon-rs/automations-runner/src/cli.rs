//! `ragon automations run-one <run id>`: the process that runs one run (§4.1, §4.4).
//!
//! The scheduler (phase 2) starts it for a run it has admitted; `ragon automations run <id>` does
//! the same for "run now". It prints one line, the run's state, and exits 0 unless the run failed.

use std::cell::Cell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use ragon_automations::{
    AutomationError, AutomationKind, AutomationStore, LoadedAutomation, RunState,
    validate_automation_id,
};

use crate::appserver::{ChildTransport, Client, RuntimeTransport, SocketTransport};
use crate::env::{browser_declaration_with, run_env};
use crate::limits::Limits;
use crate::permissions::SKIP_NO_LIVE_APP_SERVER;
use crate::limits::scope_unit;
use crate::run::{Host, RunInput, SystemHost, ragon_program, run_attempts};

/// Parsed arguments of `run-one`.
#[derive(Debug, PartialEq, Eq)]
pub struct Args {
    /// The run id (a run record in the starting state, or a new id for a run now).
    pub run_id: String,
    /// The automation, needed only when the run has no record yet.
    pub automation: Option<String>,
    /// The Codex home; `CODEX_HOME`, then `~/.ragon`.
    pub codex_home: PathBuf,
    /// Which of the automation's `cwds` to run on.
    pub cwd_index: usize,
    /// `[automations] task_memory`.
    pub task_memory: Option<String>,
}

/// Parses `run-one`'s arguments; every unknown one is refused.
pub fn parse_args(args: &[String], env_codex_home: Option<String>, home: Option<PathBuf>) -> Result<Args, String> {
    let mut run_id = None;
    let mut automation = None;
    let mut codex_home = env_codex_home.filter(|s| !s.is_empty()).map(PathBuf::from);
    let mut cwd_index = 0usize;
    let mut task_memory = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().cloned().ok_or(format!("{name} needs a value"));
        match arg.as_str() {
            "--automation" => automation = Some(value("--automation")?),
            "--codex-home" => codex_home = Some(PathBuf::from(value("--codex-home")?)),
            "--cwd-index" => {
                cwd_index = value("--cwd-index")?.parse().map_err(|_| "--cwd-index needs a number".to_owned())?;
            }
            "--task-memory" => task_memory = Some(value("--task-memory")?),
            other if other.starts_with("--") => return Err(format!("unknown argument {other}")),
            other if run_id.is_none() => run_id = Some(other.to_owned()),
            other => return Err(format!("unexpected argument {other}")),
        }
    }
    let codex_home = codex_home
        .or_else(|| home.map(|h| h.join(".ragon")))
        .ok_or("no Codex home: set CODEX_HOME or pass --codex-home")?;
    Ok(Args {
        run_id: run_id.ok_or("usage: run-one <run id> [--automation ID] [--codex-home DIR] [--cwd-index N]")?,
        automation,
        codex_home,
        cwd_index,
        task_memory,
    })
}

/// The command `ChildTransport` starts: `ragon app-server`, inside a scope on Linux.
pub fn app_server_command(program: &Path, limits: &Limits, scope_unit: Option<&str>) -> Vec<OsString> {
    app_server_command_with(program, &[], limits, scope_unit)
}

/// As [`app_server_command`], with `flags` (the `-c` settings of the browser declaration) before
/// the `app-server` subcommand.
pub fn app_server_command_with(program: &Path, flags: &[OsString], limits: &Limits, scope_unit: Option<&str>) -> Vec<OsString> {
    let mut inner = vec![program.as_os_str().to_owned()];
    inner.extend(flags.iter().cloned());
    inner.push(OsString::from("app-server"));
    match scope_unit {
        Some(unit) => limits.wrap(unit, &inner),
        None => inner,
    }
}

/// Resolves the run record and automation from the store before starting `run`.
pub fn resolve_run(
    store: &AutomationStore,
    parsed: &Args,
    now_ms: i64,
) -> Result<(LoadedAutomation, String, i64, Option<String>), String> {
    validate_automation_id(&parsed.run_id).map_err(|e| format!("invalid run id: {e}"))?;
    let existing = match store.find_run(&parsed.run_id) {
        Ok(r) => Some(r),
        Err(AutomationError::NotFound(_)) => None,
        Err(e) => return Err(e.to_string()),
    };
    if existing.as_ref().is_some_and(|r| r.state != RunState::Starting) {
        return Err(format!(
            "run {} already started; refusing to run it twice",
            parsed.run_id
        ));
    }
    if let (Some(rec), Some(arg_id)) = (&existing, &parsed.automation)
        && rec.automation_id != *arg_id
    {
        return Err(format!(
            "run {} belongs to automation {}, not {}",
            parsed.run_id, rec.automation_id, arg_id
        ));
    }
    let Some(automation_id) = existing
        .as_ref()
        .map(|r| r.automation_id.clone())
        .or_else(|| parsed.automation.clone())
    else {
        return Err(format!(
            "no run record for {}; pass --automation",
            parsed.run_id
        ));
    };
    let loaded = store.load(&automation_id).map_err(|e| e.to_string())?;
    let scheduled_at_ms = existing.as_ref().map_or(now_ms, |r| r.scheduled_at_ms);
    let machine = existing
        .as_ref()
        .and_then(|r| r.machine.clone())
        .or_else(|| loaded.sidecar.node.clone());
    Ok((loaded, parsed.run_id.clone(), scheduled_at_ms, machine))
}

/// Runs `run-one`; returns the exit code.
pub fn main_with(args: &[String]) -> i32 {
    let home = ragon_airgapped::home_dir();
    let parsed = match parse_args(args, std::env::var("CODEX_HOME").ok(), home.clone()) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("run-one: {e}");
            return 2;
        }
    };
    let store = AutomationStore::new(&parsed.codex_home);
    let host = SystemHost;
    let now = host.now_ms();
    let (loaded, run_id, scheduled_at_ms, machine) = match resolve_run(&store, &parsed, now) {
        Ok(resolved) => resolved,
        Err(e) => {
            eprintln!("run-one: {e}");
            return 2;
        }
    };
    let automation_id = loaded.id.clone();
    let is_heartbeat = loaded
        .file
        .as_ref()
        .is_some_and(|f| f.kind == AutomationKind::Heartbeat);
    let cwds = loaded.file.as_ref().map(|f| f.cwds.clone()).unwrap_or_default();
    let project = match cwds.get(parsed.cwd_index) {
        Some(project) => PathBuf::from(project),
        None if is_heartbeat && cwds.is_empty() && parsed.cwd_index == 0 => {
            parsed.codex_home.clone()
        }
        None => {
            eprintln!("run-one: the automation has no project number {}", parsed.cwd_index);
            return 2;
        }
    };
    let limits = Limits::new(loaded.sidecar.max_minutes, parsed.task_memory.as_deref());
    let input = RunInput {
        store: &store,
        automation: &loaded,
        run_id,
        scheduled_at_ms,
        project,
        machine,
        limits: limits.clone(),
        deadline_override: None,
    };
    let vllm_host = std::env::var("DREAMFERENCE_VLLM_HOST").ok();
    let explicit_socket = std::env::var_os("RAGON_APP_SERVER_SOCKET")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let linux = cfg!(target_os = "linux");
    let unit = scope_unit(&input.run_id);
    let spawned_scope = Cell::new(false);
    let record = run_attempts(&input, &host, |cwd, airgapped, unattended_browser| {
        if is_heartbeat {
            // A heartbeat never spawns a private app-server: it could not see another process's
            // live turn on the bound thread and would write into a rollout in use.
            return match SocketTransport::connect_for_home(
                &parsed.codex_home,
                home.as_deref(),
                explicit_socket.as_deref(),
            ) {
                Some(sock) => Ok(Client::new(RuntimeTransport::Socket(sock))),
                None => Err(SKIP_NO_LIVE_APP_SERVER.to_owned()),
            };
        }
        let env = run_env(&parsed.codex_home, &automation_id, vllm_host.as_deref(), airgapped);
        // On Linux the memory and time limits are not optional: without a scope no run starts.
        if linux && !scope_works() {
            return Err("systemd-run --user --scope is not available; refusing to run without limits".to_owned());
        }
        if spawned_scope.get() {
            let _ = ragon_safegit::programs::start("systemctl")
                .args(["--user", "stop", &format!("{unit}.scope")])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        spawned_scope.set(linux);
        // BR-2: an automation may read pages in the clean browser, read-only, unless the run is
        // `/airgapped on`, which has no browser at all.
        // Its full path: `systemd-run` would look a name up again, in the project.
        let program = ragon_safegit::programs::chosen(ragon_program().as_os_str(), cwd).map_err(|e| e.to_string())?;
        let flags = if unattended_browser {
            let config_path = std::env::var_os("DREAMFERENCE_CONFIG_PATH")
                .filter(|path| !path.is_empty())
                .and_then(|path| std::path::absolute(path).ok());
            browser_declaration_with(&program, &parsed.codex_home, config_path.as_deref())
        } else {
            Vec::new()
        };
        let argv = app_server_command_with(&program, &flags, &limits, linux.then_some(unit.as_str()));
        start_limited(argv, &env, cwd, &limits)
            .map(RuntimeTransport::Child)
            .map(Client::new)
            .map_err(|e| e.to_string())
    });
    if spawned_scope.get() {
        // The scope outlives the app-server only if the model detached something; stop it all.
        let _ = ragon_safegit::programs::start("systemctl")
            .args(["--user", "stop", &format!("{unit}.scope")])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    println!("{} {}", record.run_id, state_name(record.state));
    i32::from(matches!(record.state, RunState::Failed))
}

/// Starts the app-server on Linux, where `argv` already puts it in its scope.
#[cfg(target_os = "linux")]
fn start_limited(argv: Vec<OsString>, env: &[(String, String)], cwd: &Path, _: &Limits) -> std::io::Result<ChildTransport> {
    ChildTransport::spawn(&argv, env, cwd)
}

/// Starts the app-server on a Mac, held by the runner itself and at a lower priority: no quota of the
/// processor can be set there. `nice` becomes the app-server, so the pid stays the group's.
#[cfg(target_os = "macos")]
fn start_limited(argv: Vec<OsString>, env: &[(String, String)], cwd: &Path, limits: &Limits) -> std::io::Result<ChildTransport> {
    let mut nice: Vec<OsString> = ["/usr/bin/nice", "-n", "10"].map(OsString::from).into();
    nice.extend(argv);
    ChildTransport::spawn_contained(&nice, env, cwd, limits.caps())
}

/// Starts the app-server on Windows in a Job Object with the limits of the Linux scope.
#[cfg(windows)]
fn start_limited(argv: Vec<OsString>, env: &[(String, String)], cwd: &Path, limits: &Limits) -> std::io::Result<ChildTransport> {
    ChildTransport::spawn_contained(&argv, env, cwd, limits.caps())
}

/// Nothing holds the limits of a run on this system, so none starts.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn start_limited(_: Vec<OsString>, _: &[(String, String)], _: &Path, _: &Limits) -> std::io::Result<ChildTransport> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "the limits of a run cannot be held on this system; refusing to run without them"))
}

/// Whether a user scope can be created: the version check passes without a user manager.
fn scope_works() -> bool {
    let Ok(nothing) = ragon_safegit::programs::find("true") else { return false };
    ragon_safegit::programs::start("systemd-run")
        .args(["--user", "--scope", "--quiet", "--collect"])
        .arg(nothing)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn state_name(state: RunState) -> &'static str {
    match state {
        RunState::Starting => "starting",
        RunState::Running => "running",
        RunState::NeedsApproval => "needs_approval",
        RunState::Done => "done",
        RunState::Failed => "failed",
        RunState::TimedOut => "timed_out",
        RunState::Skipped => "skipped",
        RunState::Missed => "missed",
    }
}
