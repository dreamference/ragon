//! The `ragon automations` CLI (`specs/DREAMFERENCE_RAGON_AUTOMATIONS.md` §1.4, §3.3, §4.1, §4.2,
//! §5, §6.3):
//! - `list`, `show`, `add`, `edit`, `pause`, `resume`, `run`, `rm`: manage automations in the
//!   local store, forwarding actions on automations owned by another machine to the primary's
//!   `/api/automations`;
//! - `import`: copy automations from `~/.codex/automations` as `PAUSED` without touching the
//!   upstream folder;
//! - `doctor`: report the age of the scheduler loop's last tick, invalid files, feature
//!   requirements, airgapped state and admission blockers;
//! - `serve` and `run-one`: the client scheduler loop and single-run process entry points (§4.1).

pub mod args;
pub mod commands;
pub mod doctor;
pub mod enable;
pub mod remote;

use std::path::{Path, PathBuf};
use serde_json::Value;

/// Captured command output and exit code, allowing deterministic in-process testing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

impl Output {
    pub fn ok(stdout: impl Into<String>) -> Self {
        Self { stdout: stdout.into(), stderr: String::new(), exit_code: 0 }
    }

    pub fn err(exit_code: i32, stderr: impl Into<String>) -> Self {
        Self { stdout: String::new(), stderr: stderr.into(), exit_code }
    }
}

/// Runtime inputs for the CLI, injectable in tests so no test touches the host machine.
#[derive(Clone, Debug)]
pub struct Environment {
    /// User home directory (`$HOME` / `%USERPROFILE%`).
    pub home: PathBuf,
    /// Ragon Codex home (`$CODEX_HOME`, else `~/.ragon`).
    pub codex_home: PathBuf,
    /// Upstream Codex home for `import` (`~/.codex` by default).
    pub upstream_codex_home: PathBuf,
    /// Current working directory for resolving relative `--cwd` / `--prompt-file` paths.
    pub cwd: PathBuf,
    /// This machine's owner name (`RAGON_AUTOMATIONS_NODE`, `node-id`, or `"local"`).
    pub machine: String,
    /// Local IANA timezone (`UTC` fallback).
    pub timezone: String,
    /// Current Unix timestamp in milliseconds.
    pub now_ms: i64,
    /// Editor argv override (`$VISUAL`, `$EDITOR`, else `["vi"]`).
    pub editor: Vec<String>,
    /// Optional primary web URL (HTTPS, or plain HTTP on loopback).
    pub primary_api_url: Option<String>,
    /// Local web port (override, then server.json, then 3100).
    pub local_web_port: u16,
    /// Optional explicit cookie (`ragon_device=...` or `ragon_session=...`) for `/api/automations`.
    pub api_cookie: Option<String>,
    /// Optional explicit runner argv (`ragon-automation-run-one` override).
    pub runner_argv: Option<Vec<String>>,
    /// Optional system `requirements.toml` path (`/etc/codex/requirements.toml` on Linux).
    pub system_requirements_path: Option<PathBuf>,
    /// Airgapped level (`off` or `on`).
    pub airgapped: bool,
}

/// The port of the local `ragon web`: what it wrote to `<codex_home>/web/server.json` at start
/// (`ragon web --port N`), else 3100.
pub fn running_web_port(codex_home: &Path) -> u16 {
    std::fs::read_to_string(codex_home.join("web").join("server.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.get("port")?.as_u64())
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port != 0)
        .unwrap_or(3100)
}

impl Environment {
    /// Builds [`Environment`] from the current process environment.
    pub fn from_process() -> Result<Self, String> {
        let home = ragon_node_locator::home_dir()
            .ok_or_else(|| "HOME is not set.".to_string())?;
        let codex_home = std::env::var_os("CODEX_HOME")
            .filter(|val| !val.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".ragon"));
        let upstream_codex_home = std::env::var_os("RAGON_UPSTREAM_CODEX_HOME")
            .filter(|val| !val.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".codex"));
        let cwd = std::env::current_dir().unwrap_or_else(|_| home.clone());
        let machine = ragon_automations_sched::host::machine_name(&home);
        let timezone = std::env::var("RAGON_AUTOMATIONS_TZ")
            .ok()
            .filter(|tz| !tz.trim().is_empty())
            .unwrap_or_else(ragon_automations_sched::host::local_timezone);
        let now_ms = ragon_automations_sched::serve::now_ms();
        let editor_raw = std::env::var("VISUAL")
            .ok()
            .filter(|val| !val.trim().is_empty())
            .or_else(|| std::env::var("EDITOR").ok().filter(|val| !val.trim().is_empty()))
            .unwrap_or_else(|| "vi".to_string());
        let editor: Vec<String> = editor_raw.split_whitespace().map(str::to_string).collect();
        let primary_api_url = std::env::var("RAGON_AUTOMATIONS_API_URL")
            .ok()
            .map(|url| url.trim().to_string())
            .filter(|url| !url.is_empty());
        let local_web_port = std::env::var("RAGON_WEB_PORT")
            .ok()
            .and_then(|port| port.parse::<u16>().ok())
            .unwrap_or_else(|| running_web_port(&codex_home));
        let api_cookie = std::env::var("RAGON_AUTOMATIONS_COOKIE")
            .ok()
            .map(|cookie| cookie.trim().to_string())
            .filter(|cookie| !cookie.is_empty());
        let runner_argv = std::env::var("RAGON_AUTOMATION_RUNNER")
            .ok()
            .map(|raw| raw.split_whitespace().map(str::to_string).collect::<Vec<_>>())
            .filter(|parts| !parts.is_empty());
        let system_requirements_path = match std::env::var("RAGON_REQUIREMENTS_TOML") {
            Ok(val) if val.trim().is_empty() => None,
            Ok(val) => Some(PathBuf::from(val)),
            Err(_) => {
                #[cfg(windows)]
                let default_path = PathBuf::from(r"C:\requirements.toml");
                #[cfg(not(windows))]
                let default_path = PathBuf::from("/etc/codex/requirements.toml");
                Some(default_path)
            }
        };
        let airgapped = ragon_airgapped::resolve_in(
            &[],
            std::env::var(ragon_airgapped::ENV_VAR).ok(),
            &cwd,
        )
        .level
            == ragon_airgapped::Level::On;
        Ok(Self {
            home,
            codex_home,
            upstream_codex_home,
            cwd,
            machine,
            timezone,
            now_ms,
            editor,
            primary_api_url,
            local_web_port,
            api_cookie,
            runner_argv,
            system_requirements_path,
            airgapped,
        })
    }

    /// Resolves the `ragon-automation-run-one` runner command if installed.
    pub fn find_runner(&self) -> Option<Vec<String>> {
        if let Some(argv) = &self.runner_argv {
            let first = Path::new(&argv[0]);
            if first.is_file() || (!argv[0].contains('/') && !argv[0].contains('\\')) {
                return Some(argv.clone());
            }
            return None;
        }
        let exe_name = if cfg!(windows) { "ragon-automation-run-one.exe" } else { "ragon-automation-run-one" };
        if let Ok(current) = std::env::current_exe()
            && let Some(dir) = current.parent()
        {
            let beside = dir.join(exe_name);
            if beside.is_file() {
                return Some(vec![beside.to_string_lossy().into_owned()]);
            }
        }
        let installed = self.home.join(".local/share/dreamference/ragon/bin").join(exe_name);
        installed.is_file().then(|| vec![installed.to_string_lossy().into_owned()])
    }
}

/// Runs `ragon automations <args>` with the process environment, printing to stdout/stderr.
pub fn run(args: &[String]) -> i32 {
    ragon_automations_sched::ask_the_nodes_service();
    if matches!(args.first().map(String::as_str), Some("help" | "--help" | "-h")) {
        print!("{}", args::USAGE);
        return 0;
    }
    let env = match Environment::from_process() {
        Ok(env) => env,
        Err(err) => {
            eprintln!("ragon automations: {err}");
            return 1;
        }
    };
    let output = run_with_env(args, &env);
    if !output.stdout.is_empty() {
        print!("{}", output.stdout);
    }
    if !output.stderr.is_empty() {
        eprint!("{}", output.stderr);
    }
    output.exit_code
}

/// Runs `ragon automations <args>` against an explicit [`Environment`].
pub fn run_with_env(args: &[String], env: &Environment) -> Output {
    run_with_env_on(std::env::consts::OS, args, env)
}

/// [`run_with_env`] on `system`, as [`std::env::consts::OS`] spells it.
pub fn run_with_env_on(system: &str, args: &[String], env: &Environment) -> Output {
    commands::dispatch(system, args, env)
}

#[cfg(test)]
mod running_port_tests {
    use super::running_web_port;

    #[test]
    fn the_local_port_is_the_one_the_running_server_wrote() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(running_web_port(home.path()), 3100, "no server.json: the default");
        std::fs::create_dir_all(home.path().join("web")).unwrap();
        std::fs::write(home.path().join("web/server.json"), r#"{"pid": 7, "port": 8788}"#).unwrap();
        assert_eq!(running_web_port(home.path()), 8788);
        std::fs::write(home.path().join("web/server.json"), "not json").unwrap();
        assert_eq!(running_web_port(home.path()), 3100);
    }
}
