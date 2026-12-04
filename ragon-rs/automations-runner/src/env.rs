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
    ];
    if airgapped {
        env.push((AIRGAPPED.to_owned(), "on".to_owned()));
    }
    env
}
