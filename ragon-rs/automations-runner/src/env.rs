//! The environment of a run (§4.4 step 6, row 43 of §1).

use std::path::Path;

/// Names of the variables the runner sets.
pub const CODEX_HOME: &str = "CODEX_HOME";
/// Where unattended callers name the model server (AGENTS.md: a node browse would be counted as egress).
pub const VLLM_HOST: &str = "DREAMFERENCE_VLLM_HOST";
/// The id of the automation the process runs for.
pub const AUTOMATION_ID: &str = "RAGON_AUTOMATION_ID";
/// The `/airgapped` level, fixed for the run: a worktree has no copy of the project's untracked
/// `dreamference.toml`, and the agent must not be able to loosen the level by editing it.
pub const AIRGAPPED: &str = "DREAMFERENCE_RAGON_AIRGAPPED";

/// What tells `ragon` that nobody waits for this process's answers: its requests then go after those
/// of people at the primary (ragon-rs/src/request_class.rs).
pub const CLASS: &str = "DREAMFERENCE_RAGON_CLASS";
/// The same for one turn in the user's own app-server (a heartbeat): the key in its metadata.
pub const CLASS_KEY: &str = "ragon_class";
/// The class of every automation.
pub const BACKGROUND: &str = "background";

/// The model server's address when nothing names one: a node uses loopback.
pub const DEFAULT_VLLM_HOST: &str = "127.0.0.1";

/// The variables a run's `ragon app-server` (and so every shell it starts) gets.
///
/// Args:
///     codex_home: The Codex home; exported so `memory.md` is not lost (upstream bug #14742).
///     automation_id: The automation's id.
///     vllm_host: The caller's `DREAMFERENCE_VLLM_HOST`, if any; loopback otherwise.
///     airgapped: Whether `/airgapped` is `on` for the run; fixes the level for the app-server.
pub fn run_env(
    codex_home: &Path,
    automation_id: &str,
    vllm_host: Option<&str>,
    airgapped: bool,
) -> Vec<(String, String)> {
    let host = match vllm_host {
        Some(h) if !h.trim().is_empty() => h.trim().to_owned(),
        _ => DEFAULT_VLLM_HOST.to_owned(),
    };
    let mut env = vec![
        (CODEX_HOME.to_owned(), codex_home.to_string_lossy().into_owned()),
        (VLLM_HOST.to_owned(), host),
        (AUTOMATION_ID.to_owned(), automation_id.to_owned()),
        (CLASS.to_owned(), BACKGROUND.to_owned()),
    ];
    if airgapped {
        env.push((AIRGAPPED.to_owned(), "on".to_owned()));
    }
    env
}

/// Whether the user's config opts an automation into unattended browsing.
pub(crate) fn bridge_browser_enabled(codex_home: &Path) -> bool {
    std::fs::read_to_string(codex_home.join("config.toml"))
        .ok()
        .and_then(|document| document.parse::<toml::Table>().ok())
        .and_then(|table| table.get("features")?.get("bridge_browser")?.as_bool())
        .unwrap_or(false)
}

/// Nonempty read-only mode marker. The historic name also works with older declarations.
pub const BROWSER_LOG: &str = "RAGON_BROWSER_UNATTENDED_LOG";

/// The server's `-c` flags that declare the browser tools for an unattended run (BR-2): the
/// current executable as `browser serve`, the read-only mode marker, and `CODEX_HOME`. They go before the
/// `app-server` subcommand. No flag is given when `/airgapped` is on: that run has no browser.
pub fn browser_declaration(program: &Path, codex_home: &Path) -> Vec<std::ffi::OsString> {
    let q = |p: &Path| serde_json::Value::String(p.to_string_lossy().into_owned()).to_string();
    let mut out = Vec::new();
    for setting in [
        format!("mcp_servers.ragon_browser.command={}", q(program)),
        "mcp_servers.ragon_browser.args=[\"browser\", \"serve\"]".to_owned(),
        format!(r#"mcp_servers.ragon_browser.env.{BROWSER_LOG}="1""#),
        format!("mcp_servers.ragon_browser.env.{CODEX_HOME}={}", q(codex_home)),
    ] {
        out.push("-c".into());
        out.push(setting.into());
    }
    out
}

/// [`browser_declaration`] for a run whose user keeps the configuration at `config_path`: the
/// browser server gets a clean environment, so the place is handed on by name.
pub fn browser_declaration_with(
    program: &Path,
    codex_home: &Path,
    config_path: Option<&Path>,
) -> Vec<std::ffi::OsString> {
    let mut out = browser_declaration(program, codex_home);
    if let Some(path) = config_path {
        let path = serde_json::Value::String(path.to_string_lossy().into_owned());
        out.push("-c".into());
        out.push(format!("mcp_servers.ragon_browser.env.DREAMFERENCE_CONFIG_PATH={path}").into());
    }
    out
}
