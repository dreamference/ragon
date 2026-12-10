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

/// The variable that turns the browser server into the unattended read-only one (BROWSER_USE
/// BR-2); its value is the denial log. The same name as `ragon_browser::unattended::LOG_ENV`,
/// pinned by a test in the browser crate's consumer (`tests/browser.rs`).
pub const BROWSER_LOG: &str = "RAGON_BROWSER_UNATTENDED_LOG";

/// Entries read back from a denial log, and the length of each.
pub const MAX_DENIALS: usize = 101;
const MAX_DENIAL_CHARS: usize = 300;

/// Where a run's browser denial log lives: beside the automation's sidecar, not in its `runs`
/// folder, which the engine lists.
pub fn browser_log_path(store: &ragon_automations::AutomationStore, automation_id: &str, run_id: &str) -> std::path::PathBuf {
    store
        .sidecar_dir(automation_id)
        .join("browser-denials")
        .join(format!("{run_id}.jsonl"))
}

/// Makes the folder and removes an old log of the same run, so a rerun never inherits denials.
pub fn prepare_browser_log(path: &Path) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The server's `-c` flags that declare the browser tools for an unattended run (BR-2): the
/// current executable as `browser serve`, the denial log, and `CODEX_HOME`. They go before the
/// `app-server` subcommand. No flag is given when `/airgapped` is on: that run has no browser.
pub fn browser_declaration(program: &Path, log: &Path, codex_home: &Path) -> Vec<std::ffi::OsString> {
    let q = |p: &Path| serde_json::Value::String(p.to_string_lossy().into_owned()).to_string();
    let mut out = Vec::new();
    for setting in [
        format!("mcp_servers.ragon_browser.command={}", q(program)),
        "mcp_servers.ragon_browser.args=[\"browser\", \"serve\"]".to_owned(),
        format!("mcp_servers.ragon_browser.env.{BROWSER_LOG}={}", q(log)),
        format!("mcp_servers.ragon_browser.env.{CODEX_HOME}={}", q(codex_home)),
    ] {
        out.push("-c".into());
        out.push(setting.into());
    }
    out
}

/// Reads the denial log back as report lines and removes it. The log is a file the model could
/// have reached, so every line is cleaned again, and the count is capped.
pub fn take_browser_denials(path: &Path) -> Vec<String> {
    let lines = read_bounded_lines(path);
    let _ = std::fs::remove_file(path);
    lines
        .iter()
        .take(MAX_DENIALS)
        .filter_map(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .filter_map(|v| v.get("line").and_then(|l| l.as_str()).map(clean_line))
        .filter(|line| !line.trim().is_empty())
        .collect()
}

/// Bytes read from the denial log at most: the log is writable by the run, so it is never read
/// whole. A longer file is cut here (the cut line is dropped by the JSON parse).
pub const MAX_LOG_BYTES: u64 = 256 * 1024;

/// Up to `MAX_DENIALS` lines and `MAX_LOG_BYTES` bytes of a regular file. A link, a pipe, a
/// device or a directory gives nothing, and the file opened is the one that was checked.
fn read_bounded_lines(path: &Path) -> Vec<String> {
    use std::io::{BufRead, Read};
    let Some(file) = open_regular_for_read(path) else {
        return Vec::new();
    };
    let reader = std::io::BufReader::new(file.take(MAX_LOG_BYTES));
    let mut out = Vec::new();
    for line in reader.split(b'\n').take(MAX_DENIALS) {
        let Ok(bytes) = line else { break };
        out.push(String::from_utf8_lossy(&bytes).into_owned());
    }
    out
}

/// Opens a path for reading without blocking and without following a final link, then checks the
/// handle (not the path): a regular file with one name. A pipe or device would block an ordinary
/// open, a link is refused by the open, a hard-linked file is refused, and so is a Windows
/// reparse point.
fn open_regular_for_read(path: &Path) -> Option<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return None;
        }
    }
    Some(file)
}

fn clean_line(text: &str) -> String {
    let mut out: String = text
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    if out.chars().count() > MAX_DENIAL_CHARS {
        out = out.chars().take(MAX_DENIAL_CHARS).collect();
        out.push_str("...");
    }
    out
}
