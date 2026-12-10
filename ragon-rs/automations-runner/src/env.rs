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

/// Logs this process created, by path: the runner keeps the handle of the file it made, and the
/// readback goes through that handle, never through the path (a path the run could reach may
/// name another file by then).
static CREATED_LOGS: std::sync::Mutex<Vec<(std::path::PathBuf, std::fs::File)>> =
    std::sync::Mutex::new(Vec::new());

/// Makes the folder (owner only), removes an old log of the same run, creates the log exclusively
/// (a new file with one name, never a followed link) and keeps its handle. The browser server
/// appends to that file; the report is read back from this handle.
pub fn prepare_browser_log(path: &Path) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true).append(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_CLOEXEC);
    }
    let file = options.open(path)?;
    if !is_single_regular(&file) {
        let _ = std::fs::remove_file(path);
        return Err(std::io::Error::other("the denial log is not a plain file with one name"));
    }
    let mut logs = CREATED_LOGS.lock().unwrap_or_else(|p| p.into_inner());
    logs.retain(|(p, _)| p != path);
    logs.push((path.to_path_buf(), file));
    Ok(())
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
/// have reached, so every line is cleaned again, and the count is capped. Only the file this
/// process created for the run is read (through its retained handle); a path with no such
/// handle, or whose file now has another name, gives nothing.
pub fn take_browser_denials(path: &Path) -> Vec<String> {
    let created = {
        let mut logs = CREATED_LOGS.lock().unwrap_or_else(|p| p.into_inner());
        logs.iter().position(|(p, _)| p == path).map(|i| logs.remove(i).1)
    };
    let lines = created.map(|file| read_bounded_lines(&file)).unwrap_or_default();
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

/// Up to `MAX_DENIALS` lines and `MAX_LOG_BYTES` bytes from the retained handle, if it still is
/// a regular file with one name.
fn read_bounded_lines(file: &std::fs::File) -> Vec<String> {
    use std::io::{BufRead, Read, Seek, SeekFrom};
    if !is_single_regular(file) {
        return Vec::new();
    }
    let mut handle = file;
    if handle.seek(SeekFrom::Start(0)).is_err() {
        return Vec::new();
    }
    let reader = std::io::BufReader::new(handle.take(MAX_LOG_BYTES));
    let mut out = Vec::new();
    for line in reader.split(b'\n').take(MAX_DENIALS) {
        let Ok(bytes) = line else { break };
        out.push(String::from_utf8_lossy(&bytes).into_owned());
    }
    out
}

/// Whether the handle (not a path) is a regular file with exactly one name and, on Windows,
/// no reparse point. The link count is read from the handle on both platforms.
fn is_single_regular(file: &std::fs::File) -> bool {
    let Ok(meta) = file.metadata() else {
        return false;
    };
    if !meta.file_type().is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // 0 is our own file after the run unlinked or replaced its name: nothing else can name it.
        meta.nlink() <= 1
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        const REPARSE_POINT: u32 = 0x400;
        // SAFETY: the handle is valid for the call and the struct is plain data.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) };
        ok != 0 && info.nNumberOfLinks == 1 && info.dwFileAttributes & REPARSE_POINT == 0
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = meta;
        false
    }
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
