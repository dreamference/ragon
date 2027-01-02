//! The phone repository service (`specs/DREAMFERENCE_RAGON_CHAT_REPOS.md` §3, §4, §5.4, §9, §14):
//! settings from `[chat_repos]`, the node's Forgejo client, bare clones and per-thread worktrees
//! under `$CODEX_HOME/chat-repos/`, and the `/api/repos` read and checkout routes.

use std::collections::HashMap;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use axum::Router;
use axum::body::Bytes;
use axum::extract::Query;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::get;
use axum::routing::post;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::process::Command;

use crate::auth;
use crate::server::Server;
use crate::server::header_str;

/// Default base URL of the node's Forgejo service when `server::Config::forge_url` is `None`.
pub const DEFAULT_FORGE_URL: &str = "http://127.0.0.1:3200";
/// File in `state_dir` holding the `ragon-phone` account's token (`0600`).
pub const TOKEN_FILE: &str = "forge-phone-token";
/// Helper script written once into `state_dir` (`0700`) for `GIT_ASKPASS`.
pub const ASKPASS_SCRIPT: &str = "forge-askpass";
/// Empty directory in `state_dir` passed as `core.hooksPath` to every `git` command.
pub const EMPTY_HOOKS_DIR: &str = "empty-hooks";
/// How long the repository listing is cached in memory.
pub const LISTING_TTL: Duration = Duration::from_secs(60);
/// Timeout for the forge readiness probe (`GET /api/v1/version`).
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(3);
/// Timeout for forge API requests (`GET /api/v1/repos/search`).
pub const FORGE_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum wire bytes per Forge API reply, including headers and chunk framing.
const MAX_FORGE_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
/// Reads of a pull request reported unmergeable before `/merge` calls it a conflict, and the wait
/// between them: Forgejo reports `mergeable: false` until it has checked a new head.
const MERGEABLE_READS: u32 = 4;
const MERGEABLE_RECHECK: Duration = Duration::from_millis(500);
/// Timeout for the `systemctl --user` SWE-bench unit check.
pub const SYSTEMCTL_TIMEOUT: Duration = Duration::from_secs(2);

/// One binary gigabyte (`1024^3` bytes).
pub const GB: u64 = 1024 * 1024 * 1024;
/// Normal free-space floor on the filesystem holding `chat-repos/` (150 GB).
pub const DISK_FLOOR_BYTES: u64 = 150 * GB;
/// Free-space floor while a SWE-bench night run is active (175 GB).
pub const DISK_FLOOR_NIGHT_BYTES: u64 = 175 * GB;
/// Required headroom above the disk floor for opening a new checkout (5 GB).
pub const DISK_HEADROOM_BYTES: u64 = 5 * GB;

/// Default bridges permitted to use `/repo`.
pub const DEFAULT_BRIDGES: &[&str] = &["signal", "matrix", "telegram", "discord"];
/// Bridges recognised by `POST /api/repos/open`.
pub const KNOWN_BRIDGES: &[&str] = &["signal", "matrix", "telegram", "discord", "web"];
/// Lifetime of a single-use confirmation nonce issued by `GET /api/repos/state?intent=…` (10 minutes).
pub const CONFIRM_TTL: Duration = Duration::from_secs(10 * 60);
/// Valid `intent` values for confirmation nonces.
pub const VALID_INTENTS: &[&str] = &[
    "commit", "push", "update", "merge", "pr", "main", "budget", "access",
];
/// Maximum length (in Unicode scalar values) of a commit message in `POST /api/repos/commit`.
pub const MAX_COMMIT_MESSAGE_CHARS: usize = 5_000;
/// Maximum size in bytes of an untracked regular file for line counting or diffing (8 MiB).
pub const MAX_UNTRACKED_STAT_BYTES: u64 = 8 * 1024 * 1024;
/// Maximum diff output size in bytes before truncation (1 MiB).
pub const MAX_DIFF_OUTPUT_BYTES: usize = 1024 * 1024;
/// Suffix appended when a diff output is truncated at `MAX_DIFF_OUTPUT_BYTES`.
pub const DIFF_CUT_SUFFIX: &str = "\n(cut: open the file to see all)";
/// Timeout for network-bound `git` commands (`clone`, `fetch`, `push`).
pub const GIT_NET_TIMEOUT: Duration = Duration::from_secs(300);
/// Timeout for local `git` commands.
pub const GIT_LOCAL_TIMEOUT: Duration = Duration::from_secs(60);

/// Settings from the `[chat_repos]` table of `~/.config/dreamference/config.toml`
/// (`specs/DREAMFERENCE_RAGON_CHAT_REPOS.md` §14).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatReposSettings {
    pub enabled: bool,
    pub bridges: Vec<String>,
    pub allow_main: Vec<String>,
    pub full_access: bool,
    pub max_checkouts: usize,
    pub idle_days: u64,
    pub tokens_per_day: u64,
    pub work_answer_seconds: u64,
    pub work_tool_calls: u64,
    pub work_command_seconds: u64,
}

impl Default for ChatReposSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            bridges: DEFAULT_BRIDGES.iter().map(|s| (*s).to_string()).collect(),
            allow_main: Vec::new(),
            full_access: false,
            max_checkouts: 30,
            idle_days: 14,
            tokens_per_day: 3_000_000,
            work_answer_seconds: 1800,
            work_tool_calls: 200,
            work_command_seconds: 600,
        }
    }
}

impl ChatReposSettings {
    /// Reads `[chat_repos]` from the user's configuration file, or returns defaults when absent.
    pub fn load() -> Self {
        Self::load_from(ragon_airgapped::user_config_file().as_deref())
    }

    /// Reads `[chat_repos]` from `path`, or returns defaults when `path` is `None` or unreadable.
    pub fn load_from(path: Option<&Path>) -> Self {
        let Some(path) = path else { return Self::default() };
        let Ok(text) = std::fs::read_to_string(path) else { return Self::default() };
        Self::from_toml(&text)
    }

    /// Parses `[chat_repos]` from TOML text; missing or ill-typed keys fall back to defaults.
    pub fn from_toml(text: &str) -> Self {
        let mut settings = Self::default();
        let Ok(root) = text.parse::<toml::Table>() else { return settings };
        let Some(table) = root.get("chat_repos").and_then(toml::Value::as_table) else { return settings };

        // A value the user wrote but not as a boolean (`"false"`, `0`) turns repositories off rather
        // than leaving the default on; only `true` or `"true"` keeps them on.
        if let Some(enabled) = table.get("enabled") {
            settings.enabled = enabled.as_bool().unwrap_or_else(|| {
                enabled
                    .as_str()
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("true"))
            });
        }
        if let Some(items) = table.get("bridges").and_then(toml::Value::as_array) {
            let parsed: Option<Vec<String>> = items
                .iter()
                .map(|v| v.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
                .collect();
            if let Some(bridges) = parsed {
                settings.bridges = bridges;
            }
        }
        if let Some(items) = table.get("allow_main").and_then(toml::Value::as_array) {
            let parsed: Option<Vec<String>> = items
                .iter()
                .map(|v| v.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
                .collect();
            if let Some(allow_main) = parsed {
                settings.allow_main = allow_main;
            }
        }
        if let Some(full_access) = table.get("full_access").and_then(toml::Value::as_bool) {
            settings.full_access = full_access;
        }
        if let Some(max_checkouts) = table.get("max_checkouts").and_then(toml::Value::as_integer).filter(|&n| n >= 0) {
            settings.max_checkouts = max_checkouts as usize;
        }
        if let Some(idle_days) = table.get("idle_days").and_then(toml::Value::as_integer).filter(|&n| n >= 0) {
            settings.idle_days = idle_days as u64;
        }
        if let Some(tokens_per_day) = table.get("tokens_per_day").and_then(toml::Value::as_integer).filter(|&n| n >= 0) {
            settings.tokens_per_day = tokens_per_day as u64;
        }
        if let Some(work_answer_seconds) = table.get("work_answer_seconds").and_then(toml::Value::as_integer).filter(|&n| n >= 0) {
            settings.work_answer_seconds = work_answer_seconds as u64;
        }
        if let Some(work_tool_calls) = table.get("work_tool_calls").and_then(toml::Value::as_integer).filter(|&n| n >= 0) {
            settings.work_tool_calls = work_tool_calls as u64;
        }
        if let Some(work_command_seconds) = table.get("work_command_seconds").and_then(toml::Value::as_integer).filter(|&n| n >= 0) {
            settings.work_command_seconds = work_command_seconds as u64;
        }
        settings
    }
}

/// Host readings needed before opening a new worktree (`libc::statvfs` free bytes and whether a
/// SWE-bench night unit is active), placed behind a trait so tests stub them without touching the
/// machine or running `systemctl`.
pub trait HostProbe: Send + Sync {
    /// Available bytes on the filesystem containing `path`.
    fn free_bytes(&self, path: &Path) -> Result<u64, String>;
    /// Whether any `ragon-swe-*` user unit is currently active.
    fn swe_night_running(&self) -> bool;
    /// Current Unix timestamp in seconds (overridable by tests).
    fn now_secs(&self) -> u64 {
        now_secs()
    }
    /// Current clock in milliseconds for turn watches (overridable by tests).
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
    /// Optional fixed UTC offset in seconds for local midnight calculation (`None` uses `libc::localtime_r`).
    fn utc_offset_seconds(&self) -> Option<i64> {
        None
    }
    /// Timeout for `run_git` on `subcommand` (`300s` for `clone`/`fetch`/`push`, `60s` otherwise; overridable by tests).
    fn git_timeout(&self, subcommand: &str) -> Duration {
        match subcommand {
            "clone" | "fetch" | "push" => GIT_NET_TIMEOUT,
            _ => GIT_LOCAL_TIMEOUT,
        }
    }
}

/// Production host probe using `libc::statvfs` and `systemctl --user`.
pub struct SystemHostProbe;

impl HostProbe for SystemHostProbe {
    fn free_bytes(&self, path: &Path) -> Result<u64, String> {
        statvfs_free_bytes(path)
    }

    fn swe_night_running(&self) -> bool {
        systemctl_swe_active()
    }
}

/// The nearest existing folder at or above `path`: what a free-space query can ask about.
fn existing_ancestor(path: &Path) -> PathBuf {
    let mut check = path.to_path_buf();
    while !check.exists() {
        let Some(parent) = check.parent() else { break };
        if parent.as_os_str().is_empty() {
            break;
        }
        check = parent.to_path_buf();
    }
    check
}

/// Free bytes available to this user on the volume holding `path` (`GetDiskFreeSpaceExW`).
#[cfg(windows)]
pub fn statvfs_free_bytes(path: &Path) -> Result<u64, String> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(directory: *const u16, available: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }
    let wide: Vec<u16> = existing_ancestor(path).as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut available = 0u64;
    // SAFETY: `wide` is NUL-terminated and outlives the call; the null totals are optional outputs.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, std::ptr::null_mut(), std::ptr::null_mut()) };
    if ok == 0 { Err(std::io::Error::last_os_error().to_string()) } else { Ok(available) }
}

/// Free bytes available to an unprivileged process on the filesystem holding `path`.
#[cfg(unix)]
pub fn statvfs_free_bytes(path: &Path) -> Result<u64, String> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let check = existing_ancestor(path);
    let c_path = CString::new(check.as_os_str().as_bytes()).map_err(|_| "invalid path".to_string())?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let block_size = if stat.f_frsize > 0 { stat.f_frsize as u64 } else { stat.f_bsize as u64 };
    Ok((stat.f_bavail as u64).saturating_mul(block_size))
}

fn systemctl_swe_active() -> bool {
    let mut child = match ragon_safegit::programs::start("systemctl")
        .args(["--user", "list-units", "--state=active", "--no-legend", "ragon-swe-*"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return false,
    };
    let deadline = Instant::now() + SYSTEMCTL_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return false;
                }
                let Some(mut stdout) = child.stdout.take() else { return false };
                let mut buf = String::new();
                if std::io::Read::read_to_string(&mut stdout, &mut buf).is_err() {
                    return false;
                }
                return buf.lines().any(|line| !line.trim().is_empty());
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => return false,
        }
    }
}

/// One repository returned by the forge's search endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForgeRepo {
    pub repo: String,
    pub default_branch: String,
    pub pushed_at: String,
    pub private: bool,
    pub archived: bool,
    pub mirror: bool,
    pub read_only: bool,
    pub clone_url: String,
    pub public_url: Option<String>,
}

/// One checkout entry stored in `$CODEX_HOME/chat-repos/index.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckoutRecord {
    pub thread: String,
    pub repo: String,
    pub bridge: String,
    pub chat: String,
    pub device: String,
    pub dir: String,
    pub branch: Option<String>,
    pub base: String,
    pub app_threads: Vec<String>,
    pub read_only: bool,
    pub created: u64,
    pub last_used: u64,
}

impl CheckoutRecord {
    pub fn has_app_thread(&self, thread_id: &str) -> bool {
        !thread_id.is_empty() && self.app_threads.iter().any(|t| t == thread_id)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "thread": self.thread,
            "repo": self.repo,
            "bridge": self.bridge,
            "chat": self.chat,
            "device": self.device,
            "dir": self.dir,
            "branch": self.branch,
            "base": self.base,
            "app_threads": self.app_threads,
            "app_thread": self.app_threads.last(),
            "read_only": self.read_only,
            "created": self.created,
            "last_used": self.last_used,
        })
    }

    pub fn from_json(value: &Value) -> Option<Self> {
        let mut app_threads: Vec<String> = value
            .get("app_threads")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(old) = value.get("app_thread").and_then(Value::as_str).filter(|s| !s.is_empty())
            && !app_threads.iter().any(|t| t == old)
        {
            app_threads.push(old.to_string());
        }
        Some(Self {
            thread: value.get("thread")?.as_str()?.to_string(),
            repo: value.get("repo")?.as_str()?.to_string(),
            bridge: value.get("bridge")?.as_str()?.to_string(),
            chat: value.get("chat")?.as_str()?.to_string(),
            device: value.get("device")?.as_str()?.to_string(),
            dir: value.get("dir")?.as_str()?.to_string(),
            branch: value.get("branch").and_then(Value::as_str).map(str::to_string),
            base: value.get("base")?.as_str()?.to_string(),
            app_threads,
            read_only: value.get("read_only")?.as_bool()?,
            created: value.get("created")?.as_u64()?,
            last_used: value.get("last_used")?.as_u64()?,
        })
    }

    /// Canonical `<bridge>:<chat>` key for daily token budgets and pending notices.
    pub fn chat_key(&self) -> String {
        chat_key_of(&self.bridge, &self.chat)
    }
}

/// The `<bridge>:<chat>` key of a chat, without doubling a prefix the chat id already has.
fn chat_key_of(bridge: &str, chat: &str) -> String {
    if chat.strip_prefix(bridge).is_some_and(|rest| rest.starts_with(':')) {
        chat.to_string()
    } else {
        format!("{bridge}:{chat}")
    }
}

/// Maximum number of repository events retained in the in-memory ring buffer.
pub const EVENT_RING_CAP: usize = 256;

/// Maximum number of deduplication keys retained across tabs.
const EVENT_DEDUP_CAP: usize = 512;

/// Milliseconds before a pending approval triggers an `ApprovalDeclineSoon` event (9 minutes).
pub const APPROVAL_DECLINE_SOON_MS: u64 = 9 * 60 * 1000;

/// Fixed set of repository actions that can be refused (CHAT_REPOS §5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RefusedAction {
    Commit,
    Push,
    Update,
    Merge,
    Pr,
    Branch,
}

impl RefusedAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Commit => "Commit",
            Self::Push => "Push",
            Self::Update => "Update",
            Self::Merge => "Merge",
            Self::Pr => "Pr",
            Self::Branch => "Branch",
        }
    }
}

/// Typed repository event kinds recorded by `ragon web` (CHAT_REPOS §5.3).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RepoEventKind {
    Switched { branch: String },
    TurnFinished { files: u32 },
    TurnStopped,
    TurnFailed,
    ApprovalWaiting,
    ApprovalDeclineSoon,
    Pushed { commits: u32 },
    Merged { branch: String, into: String },
    Refused { action: RefusedAction },
    Budget80,
    Busy,
    RepoOff { uncommitted: u32 },
    Unbounded,
}

impl RepoEventKind {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Switched { .. } => "switched",
            Self::TurnFinished { .. } => "turn_finished",
            Self::TurnStopped => "turn_stopped",
            Self::TurnFailed => "turn_failed",
            Self::ApprovalWaiting => "approval_waiting",
            Self::ApprovalDeclineSoon => "approval_decline_soon",
            Self::Pushed { .. } => "pushed",
            Self::Merged { .. } => "merged",
            Self::Refused { .. } => "refused",
            Self::Budget80 => "budget80",
            Self::Busy => "busy",
            Self::RepoOff { .. } => "repo_off",
            Self::Unbounded => "unbounded",
        }
    }

    fn dedup_tag(&self) -> String {
        match self {
            Self::Refused { action } => format!("refused:{}", action.as_str()),
            other => other.kind_name().to_string(),
        }
    }
}

impl PartialEq<&str> for RepoEventKind {
    fn eq(&self, other: &&str) -> bool {
        self.kind_name() == *other
    }
}

/// A typed repository event queued by `ChatRepos` in an in-memory ring (max 256) with a monotonic `seq`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoEvent {
    pub seq: u64,
    pub chat: String,
    pub repo: String,
    pub app_thread: Option<String>,
    pub kind: RepoEventKind,
}

impl RepoEvent {
    pub fn bridge(&self) -> &str {
        self.chat.split(':').next().unwrap_or("")
    }

    pub fn to_json(&self) -> Value {
        self.to_notice_json().unwrap_or_else(|| {
            json!({
                "seq": self.seq,
                "chat_key": self.chat,
                "repo": self.repo,
                "app_thread": self.app_thread,
                "kind": self.kind.kind_name(),
            })
        })
    }

    /// Serializes this event to the `RepoNotice` wire format for `/api/repos/notices`.
    /// Returns `None` for internal-only `Unbounded` events.
    pub fn to_notice_json(&self) -> Option<Value> {
        if matches!(self.kind, RepoEventKind::Unbounded) {
            return None;
        }
        let mut obj = serde_json::Map::new();
        obj.insert("seq".to_string(), json!(self.seq));
        obj.insert("chat_key".to_string(), json!(self.chat));
        obj.insert("repo".to_string(), json!(self.repo));
        obj.insert(
            "app_thread".to_string(),
            match &self.app_thread {
                Some(t) => json!(t),
                None => Value::Null,
            },
        );
        obj.insert("kind".to_string(), json!(self.kind.kind_name()));
        match &self.kind {
            RepoEventKind::Switched { branch } => {
                obj.insert("branch".to_string(), json!(branch));
            }
            RepoEventKind::TurnFinished { files } => {
                obj.insert("files".to_string(), json!(files));
            }
            RepoEventKind::TurnStopped
            | RepoEventKind::TurnFailed
            | RepoEventKind::ApprovalWaiting
            | RepoEventKind::ApprovalDeclineSoon
            | RepoEventKind::Budget80
            | RepoEventKind::Busy => {}
            RepoEventKind::Pushed { commits } => {
                obj.insert("commits".to_string(), json!(commits));
            }
            RepoEventKind::Merged { branch, into } => {
                obj.insert("branch".to_string(), json!(branch));
                obj.insert("into".to_string(), json!(into));
            }
            RepoEventKind::Refused { action } => {
                obj.insert("action".to_string(), json!(action.as_str()));
            }
            RepoEventKind::RepoOff { uncommitted } => {
                obj.insert("uncommitted".to_string(), json!(uncommitted));
            }
            RepoEventKind::Unbounded => return None,
        }
        Some(Value::Object(obj))
    }
}

/// Alias kept for internal compatibility where tests refer to `PendingNotice`.
pub type PendingNotice = RepoEvent;

#[derive(Default)]
struct EventRing {
    seq: u64,
    events: std::collections::VecDeque<RepoEvent>,
    dedup_order: std::collections::VecDeque<(String, String, String)>,
    dedup_set: std::collections::HashSet<(String, String, String)>,
}

#[derive(Clone, Debug)]
struct PendingRepoApproval {
    chat_key: String,
    repo: String,
    app_thread: String,
    request_key: String,
    created_ms: u64,
    warned: bool,
}

struct CachedListing {
    at: Instant,
    forge_url: String,
    repos: Vec<ForgeRepo>,
}

#[derive(Clone, Debug)]
struct ConfirmNonce {
    caller: String,
    thread: String,
    intent: String,
    issued_at: Instant,
    target: Option<NonceTarget>,
}

/// What a `push`, `pr` or `merge` confirmation was given for: the commit the checkout's `HEAD`
/// named, the branch it would push and the base it would merge into, all read when the nonce was
/// issued. The route refuses when any of them differs under the repository's lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NonceTarget {
    /// The full commit id of `HEAD` when the confirmation was asked for.
    pub head: String,
    /// The checkout's branch (`phone/<thread>`, or the base when working on it).
    pub branch: String,
    /// The branch a merge goes into.
    pub base: String,
}

/// Runtime state held by `Server` for `/api/repos`: the 60-second listing cache, per-repository
/// git locks, `index.json` lock, single-use confirmation nonces, host probe, daily per-chat token
/// budget, typed event ring, server-wide turn watches, and running-thread tracking for concurrency warnings.
pub struct ChatRepos {
    listing: tokio::sync::Mutex<Option<CachedListing>>,
    repo_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    index_lock: tokio::sync::Mutex<()>,
    index_io_lock: Mutex<()>,
    nonces: Mutex<HashMap<String, ConfirmNonce>>,
    probe: Mutex<Arc<dyn HostProbe>>,
    allow_file_protocol: std::sync::atomic::AtomicBool,
    budget: Mutex<crate::repo_limits::Budget>,
    events: Mutex<EventRing>,
    pending_approvals: Mutex<HashMap<String, PendingRepoApproval>>,
    watches: Mutex<HashMap<String, crate::relay::ActiveTurnWatch>>,
    tab_threads: Mutex<HashMap<u64, std::collections::HashSet<String>>>,
    running_threads: Mutex<HashMap<String, bool>>,
    thread_places: Mutex<HashMap<String, PathBuf>>,
    full_access_grants: Mutex<std::collections::HashSet<String>>,
    sandbox_resets_due: Mutex<HashMap<String, u64>>,
}

impl Default for ChatRepos {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatRepos {
    /// Creates a new repository service state with the default system probe.
    pub fn new() -> Self {
        Self {
            listing: tokio::sync::Mutex::new(None),
            repo_locks: Mutex::new(HashMap::new()),
            index_lock: tokio::sync::Mutex::new(()),
            index_io_lock: Mutex::new(()),
            nonces: Mutex::new(HashMap::new()),
            probe: Mutex::new(Arc::new(SystemHostProbe)),
            allow_file_protocol: std::sync::atomic::AtomicBool::new(cfg!(test)),
            budget: Mutex::new(crate::repo_limits::Budget::default()),
            events: Mutex::new(EventRing::default()),
            pending_approvals: Mutex::new(HashMap::new()),
            watches: Mutex::new(HashMap::new()),
            tab_threads: Mutex::new(HashMap::new()),
            running_threads: Mutex::new(HashMap::new()),
            thread_places: Mutex::new(HashMap::new()),
            full_access_grants: Mutex::new(std::collections::HashSet::new()),
            sandbox_resets_due: Mutex::new(HashMap::new()),
        }
    }

    /// Replaces the host probe (used by tests to stub free disk space, SWE-bench activity, and clock).
    pub fn set_probe(&self, probe: Arc<dyn HostProbe>) {
        *self.probe.lock().unwrap_or_else(|p| p.into_inner()) = probe;
    }

    /// Enables or disables `-c protocol.file.allow=always` on git commands (for local bare repo clones in tests).
    pub fn set_allow_file_protocol(&self, allow: bool) {
        self.allow_file_protocol.store(allow, std::sync::atomic::Ordering::Relaxed);
    }

    fn probe(&self) -> Arc<dyn HostProbe> {
        self.probe.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Current Unix timestamp in seconds from the configured host probe.
    pub fn now_secs(&self) -> u64 {
        self.probe().now_secs()
    }

    /// Current clock in milliseconds from the configured host probe.
    pub fn now_ms(&self) -> u64 {
        self.probe().now_ms()
    }

    fn repo_mutex(&self, repo: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.repo_locks.lock().unwrap_or_else(|p| p.into_inner());
        locks.entry(repo.to_string()).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone()
    }

    /// Clears the in-memory listing cache.
    pub async fn invalidate_listing_cache(&self) {
        *self.listing.lock().await = None;
    }

    /// Issues a 32-hex-character single-use confirmation nonce bound to `(caller, thread, intent)`.
    pub fn issue_nonce(&self, caller: &str, thread: &str, intent: &str) -> String {
        self.issue_nonce_for(caller, thread, intent, None)
    }

    /// Issues a confirmation nonce bound to `(caller, thread, intent)` and, for the intents that
    /// write to the forge, to the commit, branch and base in `target`.
    pub fn issue_nonce_for(&self, caller: &str, thread: &str, intent: &str, target: Option<NonceTarget>) -> String {
        let mut nonces = self.nonces.lock().unwrap_or_else(|p| p.into_inner());
        nonces.retain(|_, v| v.issued_at.elapsed() < CONFIRM_TTL);
        let nonce = auth::random_hex(16);
        nonces.insert(
            nonce.clone(),
            ConfirmNonce {
                caller: caller.to_string(),
                thread: thread.to_string(),
                intent: intent.to_string(),
                issued_at: Instant::now(),
                target,
            },
        );
        nonce
    }

    /// Consumes a confirmation nonce if and only if it is unexpired and matches `(caller, thread, intent)`.
    /// Removes the nonce before returning `true`.
    pub fn consume_nonce(&self, caller: &str, thread: &str, intent: &str, nonce: &str) -> bool {
        self.take_nonce(caller, thread, intent, nonce).is_some()
    }

    /// Consumes a confirmation nonce as `consume_nonce` does and answers the target it was issued
    /// for (`None` inside when it was issued without one); `None` when it is missing, expired or
    /// another caller's, thread's or intent's.
    pub fn take_nonce(&self, caller: &str, thread: &str, intent: &str, nonce: &str) -> Option<Option<NonceTarget>> {
        if nonce.len() != 32 || !nonce.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return None;
        }
        let mut nonces = self.nonces.lock().unwrap_or_else(|p| p.into_inner());
        nonces.retain(|_, v| v.issued_at.elapsed() < CONFIRM_TTL);
        let matches = nonces
            .get(nonce)
            .is_some_and(|entry| entry.caller == caller && entry.thread == thread && entry.intent == intent);
        if matches {
            nonces.remove(nonce).map(|entry| entry.target)
        } else {
            None
        }
    }

    /// Appends `thread_id` to `app_threads` on the checkout record matching `cwd` under the index lock.
    pub fn record_app_thread(&self, codex_home: &Path, cwd: &Path, thread_id: &str) -> std::io::Result<bool> {
        let _async_try = self.index_lock.try_lock();
        let _io_guard = self.index_io_lock.lock().unwrap_or_else(|p| p.into_inner());
        let ok = record_app_thread(codex_home, cwd, thread_id)?;
        if ok {
            self.record_thread_place(thread_id, cwd.to_path_buf());
        }
        Ok(ok)
    }

    /// Async counterpart to `record_app_thread` that awaits the global `index_lock`.
    pub async fn record_app_thread_async(
        &self,
        codex_home: &Path,
        cwd: &Path,
        thread_id: &str,
    ) -> std::io::Result<bool> {
        let _idx_guard = self.index_lock.lock().await;
        let _io_guard = self.index_io_lock.lock().unwrap_or_else(|p| p.into_inner());
        let ok = record_app_thread(codex_home, cwd, thread_id)?;
        if ok {
            self.record_thread_place(thread_id, cwd.to_path_buf());
        }
        Ok(ok)
    }

    /// Looks up the checkout record in `$CODEX_HOME/chat-repos/index.json` whose `app_threads`
    /// contains `app_thread` (or whose `thread` equals `app_thread`) and whose worktree directory
    /// is a valid checkout under `chat-repos/`.
    pub fn find_by_app_thread(&self, codex_home: &Path, app_thread: &str) -> Option<CheckoutRecord> {
        if app_thread.is_empty() {
            return None;
        }
        load_index(codex_home).into_iter().find(|r| {
            (r.has_app_thread(app_thread) || r.thread == app_thread)
                && is_repo_checkout(codex_home, Path::new(&r.dir))
        })
    }

    /// Grants in-memory Full Access to the checkout identified by its 8-hex `thread` id.
    pub fn grant_full_access(&self, thread: &str) {
        if !thread.is_empty() {
            self.full_access_grants
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(thread.to_string());
        }
    }

    /// Removes the in-memory Full Access grant for the checkout identified by its 8-hex `thread` id.
    /// A grant that was held leaves its checkout due for `reset_checkout_sandbox`
    /// (`sweep_full_access` runs it).
    pub fn revoke_full_access(&self, thread: &str) {
        let held = self
            .full_access_grants
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(thread);
        if held {
            self.mark_sandbox_reset_due([thread.to_string()]);
        }
    }

    /// The checkouts (8-hex `thread` ids) holding a Full Access grant now.
    pub fn full_access_granted_threads(&self) -> Vec<String> {
        self.full_access_grants.lock().unwrap_or_else(|p| p.into_inner()).iter().cloned().collect()
    }

    /// Notes that `threads` lost their grant now; the earliest loss of each is kept.
    fn mark_sandbox_reset_due(&self, threads: impl IntoIterator<Item = String>) {
        let now = self.now_secs();
        let mut due = self.sandbox_resets_due.lock().unwrap_or_else(|p| p.into_inner());
        for thread in threads {
            due.entry(thread).or_insert(now);
        }
    }

    /// Takes the reset due for one checkout, if any: the caller runs `reset_checkout_sandbox` itself.
    pub fn take_sandbox_reset_due(&self, thread: &str) -> Option<u64> {
        self.sandbox_resets_due.lock().unwrap_or_else(|p| p.into_inner()).remove(thread)
    }

    /// Takes every reset due: checkout `thread` id and the Unix second its grant was dropped.
    pub fn take_sandbox_resets_due(&self) -> Vec<(String, u64)> {
        std::mem::take(&mut *self.sandbox_resets_due.lock().unwrap_or_else(|p| p.into_inner()))
            .into_iter()
            .collect()
    }

    /// Returns whether the checkout identified by its 8-hex `thread` id currently holds an
    /// in-memory Full Access grant.
    pub fn is_full_access_granted(&self, thread: &str) -> bool {
        self.full_access_grants
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains(thread)
    }

    /// Drops every Full Access grant: the node's `[chat_repos] full_access` was seen off. Every
    /// checkout that held one is due for `reset_checkout_sandbox`.
    pub fn clear_full_access(&self) {
        let held = std::mem::take(&mut *self.full_access_grants.lock().unwrap_or_else(|p| p.into_inner()));
        self.mark_sandbox_reset_due(held);
    }

    /// Whether `record`'s checkout has Full Access now: a grant made with the typed phrase, the
    /// node's `[chat_repos] full_access` still on, the checkout writable and its air gap off. A
    /// grant that no longer stands is dropped (every grant when the setting is off), so turning the
    /// setting or the air gap back never brings one back without the phrase typed again.
    pub fn effective_full_access(&self, settings: &ChatReposSettings, record: &CheckoutRecord) -> bool {
        if !settings.full_access {
            self.clear_full_access();
            return false;
        }
        if !self.is_full_access_granted(&record.thread) {
            return false;
        }
        if record.read_only || record_airgapped_on(record, Path::new(&record.dir)) {
            self.revoke_full_access(&record.thread);
            return false;
        }
        true
    }

    /// Records a typed repository event in the bounded ring (max 256) with optional deduplication
    /// on `(app_thread, dedup_key, kind)`. Returns `Some(seq)` if recorded, or `None` if deduplicated.
    pub fn record_event(
        &self,
        chat: &str,
        repo: &str,
        app_thread: Option<&str>,
        dedup_key: Option<&str>,
        kind: RepoEventKind,
    ) -> Option<u64> {
        let mut ring = self.events.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(dkey) = dedup_key {
            let tuple = (
                app_thread.unwrap_or("").to_string(),
                dkey.to_string(),
                kind.dedup_tag(),
            );
            if ring.dedup_set.contains(&tuple) {
                return None;
            }
            ring.dedup_set.insert(tuple.clone());
            ring.dedup_order.push_back(tuple);
            while ring.dedup_order.len() > EVENT_DEDUP_CAP {
                if let Some(old) = ring.dedup_order.pop_front() {
                    ring.dedup_set.remove(&old);
                }
            }
        }
        ring.seq += 1;
        let seq = ring.seq;
        let valid_app_thread = app_thread
            .filter(|id| crate::telegram_app::valid_open_thread_id(id))
            .map(str::to_string);
        ring.events.push_back(RepoEvent {
            seq,
            chat: chat.to_string(),
            repo: repo.to_string(),
            app_thread: valid_app_thread,
            kind,
        });
        while ring.events.len() > EVENT_RING_CAP {
            ring.events.pop_front();
        }
        Some(seq)
    }

    /// Records a typed repository event for `record`, resolving `app_thread` from the provided
    /// thread id, `record.app_threads`, or `record.thread`.
    pub fn record_event_for_record(
        &self,
        record: &CheckoutRecord,
        app_thread: Option<&str>,
        dedup_key: Option<&str>,
        kind: RepoEventKind,
    ) -> Option<u64> {
        let resolved_thread = app_thread
            .filter(|id| crate::telegram_app::valid_open_thread_id(id))
            .or_else(|| {
                record
                    .app_threads
                    .iter()
                    .rev()
                    .map(String::as_str)
                    .find(|id| crate::telegram_app::valid_open_thread_id(id))
            })
            .or_else(|| {
                crate::telegram_app::valid_open_thread_id(&record.thread).then_some(record.thread.as_str())
            });
        let mut ring = self.events.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(dkey) = dedup_key {
            let tuple = (
                app_thread.unwrap_or(&record.thread).to_string(),
                dkey.to_string(),
                kind.dedup_tag(),
            );
            if ring.dedup_set.contains(&tuple) {
                return None;
            }
            ring.dedup_set.insert(tuple.clone());
            ring.dedup_order.push_back(tuple);
            while ring.dedup_order.len() > EVENT_DEDUP_CAP {
                if let Some(old) = ring.dedup_order.pop_front() {
                    ring.dedup_set.remove(&old);
                }
            }
        }
        ring.seq += 1;
        let seq = ring.seq;
        ring.events.push_back(RepoEvent {
            seq,
            chat: record.chat_key(),
            repo: record.repo.clone(),
            app_thread: resolved_thread.map(str::to_string),
            kind,
        });
        while ring.events.len() > EVENT_RING_CAP {
            ring.events.pop_front();
        }
        Some(seq)
    }

    /// Checks whether `(app_thread, dedup_key, kind_tag)` has already been recorded.
    pub fn has_event_dedup(&self, app_thread: &str, dedup_key: &str, kind_tag: &str) -> bool {
        let ring = self.events.lock().unwrap_or_else(|p| p.into_inner());
        ring.dedup_set.contains(&(
            app_thread.to_string(),
            dedup_key.to_string(),
            kind_tag.to_string(),
        ))
    }

    /// Records `ApprovalWaiting` for `record` and schedules the 9-minute `ApprovalDeclineSoon` check.
    pub fn record_approval_waiting(
        &self,
        record: &CheckoutRecord,
        thread_id: &str,
        request_key: &str,
    ) {
        if self
            .record_event_for_record(
                record,
                Some(thread_id),
                Some(request_key),
                RepoEventKind::ApprovalWaiting,
            )
            .is_some()
        {
            let now_ms = self.now_ms();
            let resolved_thread = if crate::telegram_app::valid_open_thread_id(thread_id) {
                thread_id.to_string()
            } else if let Some(valid) = record
                .app_threads
                .iter()
                .rev()
                .find(|id| crate::telegram_app::valid_open_thread_id(id))
            {
                valid.clone()
            } else {
                record.thread.clone()
            };
            self.pending_approvals
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(
                    format!("{thread_id}:{request_key}"),
                    PendingRepoApproval {
                        chat_key: record.chat_key(),
                        repo: record.repo.clone(),
                        app_thread: resolved_thread,
                        request_key: request_key.to_string(),
                        created_ms: now_ms,
                        warned: false,
                    },
                );
        }
    }

    /// Marks an approval request key as answered so `ApprovalDeclineSoon` will not fire for it.
    pub fn resolve_pending_approval(&self, request_key: &str) {
        if request_key.is_empty() {
            return;
        }
        self.pending_approvals
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|_, v| v.request_key != request_key);
    }

    /// Clears all pending approvals for `thread_id` (e.g. when the turn completes or thread closes).
    pub fn clear_pending_approvals_for_thread(&self, thread_id: &str) {
        if thread_id.is_empty() {
            return;
        }
        let prefix = format!("{thread_id}:");
        self.pending_approvals
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|k, v| !k.starts_with(&prefix) && v.app_thread != thread_id);
    }

    /// Checks whether any pending approval has waited at least 9 minutes (`APPROVAL_DECLINE_SOON_MS`)
    /// and records `ApprovalDeclineSoon` once per approval.
    pub fn check_pending_approvals(&self) {
        let now_ms = self.now_ms();
        let due: Vec<PendingRepoApproval> = {
            let mut map = self.pending_approvals.lock().unwrap_or_else(|p| p.into_inner());
            let mut list = Vec::new();
            for entry in map.values_mut() {
                if !entry.warned && now_ms.saturating_sub(entry.created_ms) >= APPROVAL_DECLINE_SOON_MS {
                    entry.warned = true;
                    list.push(entry.clone());
                }
            }
            list
        };
        for item in due {
            self.record_event(
                &item.chat_key,
                &item.repo,
                Some(&item.app_thread),
                Some(&item.request_key),
                RepoEventKind::ApprovalDeclineSoon,
            );
        }
    }

    /// Queues a pending bot notice by kind name (`budget80`, `busy`, `unbounded`).
    pub fn record_notice(&self, chat: &str, repo: &str, kind: &str) {
        let typed = match kind {
            "budget80" => RepoEventKind::Budget80,
            "busy" => RepoEventKind::Busy,
            "unbounded" => RepoEventKind::Unbounded,
            _ => return,
        };
        self.record_event(chat, repo, None, None, typed);
    }

    /// Drains and returns the budget, unbounded and busy events of the ring (used by unit tests).
    pub fn take_notices(&self) -> Vec<RepoEvent> {
        self.check_pending_approvals();
        let mut ring = self.events.lock().unwrap_or_else(|p| p.into_inner());
        let (taken, kept): (Vec<RepoEvent>, Vec<RepoEvent>) = std::mem::take(&mut ring.events)
            .into_iter()
            .partition(|ev| matches!(ev.kind.kind_name(), "budget80" | "unbounded" | "busy"));
        ring.events = kept.into_iter().collect();
        taken
    }

    /// Returns `(notices, seq)` for `GET /api/repos/notices?after=<seq>`: only events with
    /// `seq > after` whose `bridge` is `telegram` or `discord` (CHAT_REPOS §5.2, §5.3).
    pub fn notices_after(&self, after: u64) -> (Vec<Value>, u64) {
        self.check_pending_approvals();
        let ring = self.events.lock().unwrap_or_else(|p| p.into_inner());
        let notices = ring
            .events
            .iter()
            .filter(|ev| ev.seq > after && matches!(ev.bridge(), "telegram" | "discord"))
            .filter_map(RepoEvent::to_notice_json)
            .collect();
        (notices, ring.seq)
    }

    /// Sets `current_repo[chat_key] = repo` in `$CODEX_HOME/chat-repos/current.json`.
    pub fn set_current_repo(
        &self,
        codex_home: &Path,
        chat_key: &str,
        repo: &str,
    ) -> std::io::Result<()> {
        let _io_guard = self.index_io_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut current = load_current_repos_to_change(codex_home)?;
        current.insert(chat_key.to_string(), repo.to_string());
        save_current_repos(codex_home, &current)
    }

    /// Clears `current_repo[chat_key]` in `$CODEX_HOME/chat-repos/current.json` and returns the previous repo.
    pub fn clear_current_repo(
        &self,
        codex_home: &Path,
        chat_key: &str,
    ) -> std::io::Result<Option<String>> {
        let _io_guard = self.index_io_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut current = load_current_repos_to_change(codex_home)?;
        let prev = current.remove(chat_key);
        save_current_repos(codex_home, &current)?;
        Ok(prev)
    }

    /// Reads `current_repo[chat_key]` from `$CODEX_HOME/chat-repos/current.json`.
    pub fn current_repo(&self, codex_home: &Path, chat_key: &str) -> Option<String> {
        load_current_repos(codex_home).remove(chat_key)
    }

    /// Records that relay tab `tab` is connected to `thread_id`.
    pub fn note_tab_thread(&self, tab: u64, thread_id: &str) {
        if !thread_id.is_empty() {
            self.tab_threads
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .entry(tab)
                .or_default()
                .insert(thread_id.to_string());
        }
    }

    /// Registers a server-wide turn watch keyed by `turn_id` and owned by `tab` if none exists yet
    /// for `turn_id`. Returns `true` when `tab` became the owner of the new watch.
    pub fn register_turn_watch(
        &self,
        record: &CheckoutRecord,
        turn_id: &str,
        thread_id: &str,
        tab: u64,
        watch: crate::repo_limits::RepoWatch,
    ) -> bool {
        if turn_id.is_empty() || thread_id.is_empty() {
            return false;
        }
        self.note_tab_thread(tab, thread_id);
        {
            let mut watches = self.watches.lock().unwrap_or_else(|p| p.into_inner());
            if watches.contains_key(turn_id) {
                return false;
            }
            watches.insert(
                turn_id.to_string(),
                crate::relay::ActiveTurnWatch {
                    turn_id: turn_id.to_string(),
                    thread_id: thread_id.to_string(),
                    chat_key: record.chat_key(),
                    repo: record.repo.clone(),
                    owner_tab: tab,
                    unfollowed: false,
                    watch,
                },
            );
        }
        true
    }

    /// Evaluates all active turn watches owned by `tab` at `now_ms()`.
    pub fn check_watches_for_tab(&self, tab: u64) -> Vec<(String, String, crate::repo_limits::RepoVerdict)> {
        self.check_pending_approvals();
        let now_ms = self.now_ms();
        let mut watches = self.watches.lock().unwrap_or_else(|p| p.into_inner());
        let mut out = Vec::new();
        for entry in watches.values_mut() {
            if entry.owner_tab == tab
                && let Some(verdict) = entry.watch.check(now_ms)
            {
                out.push((entry.thread_id.clone(), entry.turn_id.clone(), verdict));
            }
        }
        out
    }

    /// Updates the turn watch when a tool/command item starts; returns `true` if `tab` is its owner.
    pub fn on_item_started_for_tab(
        &self,
        tab: u64,
        thread_id: Option<&str>,
        turn_id: Option<&str>,
        kind: &str,
        item_id: &str,
    ) -> bool {
        let now_ms = self.now_ms();
        let mut watches = self.watches.lock().unwrap_or_else(|p| p.into_inner());
        let single_turn = (watches.len() == 1).then(|| watches.keys().next().cloned()).flatten();
        let entry = if let Some(t_id) = turn_id {
            watches.get_mut(t_id)
        } else if let Some(th_id) = thread_id {
            watches.values_mut().find(|w| w.thread_id == th_id)
        } else if let Some(t_id) = single_turn {
            watches.get_mut(&t_id)
        } else {
            None
        };
        let Some(entry) = entry else { return false };
        let owner = entry.owner_tab == tab;
        // Whichever page saw it start: the owner may close before it reads this itself. An item without
        // an id cannot be told from one the owner counted, nor a turn without one from another.
        if !owner && (item_id.is_empty() || (thread_id.is_none() && turn_id.is_none())) {
            return false;
        }
        if crate::repo_limits::is_tool(kind) {
            entry.watch.on_tool_item(item_id);
        }
        if kind == "commandExecution" && !item_id.is_empty() {
            entry.watch.on_command_started_at(item_id, now_ms);
        }
        owner
    }

    /// Updates the turn watch when `tab` is its owner and a command item completes; returns `true` if updated.
    pub fn on_item_completed_for_tab(
        &self,
        tab: u64,
        thread_id: Option<&str>,
        turn_id: Option<&str>,
        item_id: &str,
    ) -> bool {
        if item_id.is_empty() {
            return false;
        }
        let mut watches = self.watches.lock().unwrap_or_else(|p| p.into_inner());
        let single_turn = (watches.len() == 1).then(|| watches.keys().next().cloned()).flatten();
        let entry = if let Some(t_id) = turn_id {
            watches.get_mut(t_id)
        } else if let Some(th_id) = thread_id {
            watches.values_mut().find(|w| w.thread_id == th_id)
        } else if let Some(t_id) = single_turn {
            watches.get_mut(&t_id)
        } else {
            None
        };
        let Some(entry) = entry else { return false };
        // Whichever page saw it end: the owner may close before it reads this itself.
        entry.watch.on_command_finished(item_id);
        entry.owner_tab == tab
    }

    /// Feeds cumulative token usage from `tab`; if a watch is active on `thread_id`, only its
    /// `owner_tab` processes the notification and receives any resulting budget steer.
    pub fn on_token_usage_for_tab(
        &self,
        tab: u64,
        record: &CheckoutRecord,
        thread_id: &str,
        tokens_per_day: u64,
        cumulative: u64,
        first_delta: u64,
    ) -> Option<(String, String, String)> {
        {
            let watches = self.watches.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(w) = watches.values().find(|w| w.thread_id == thread_id)
                && w.owner_tab != tab
            {
                return None;
            }
        }
        let exhausted = self.add_token_usage_for_thread_from_live_call(record, thread_id, tokens_per_day, cumulative, first_delta);
        if !exhausted {
            return None;
        }
        let now_ms = self.now_ms();
        let mut watches = self.watches.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = watches.values_mut().find(|w| w.thread_id == thread_id && w.owner_tab == tab)
            && let Some(crate::repo_limits::RepoVerdict::Steer(text)) = entry.watch.steer_for_budget(now_ms)
        {
            return Some((entry.thread_id.clone(), entry.turn_id.clone(), text));
        }
        None
    }

    /// Removes the watch for `turn_id` (or all watches for `thread_id` if `turn_id` is `None`).
    pub fn remove_turn_watch(&self, turn_id: Option<&str>, thread_id: &str) {
        let mut watches = self.watches.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(t_id) = turn_id {
            watches.remove(t_id);
        } else {
            watches.retain(|_, w| w.thread_id != thread_id);
        }
    }

    /// Removes all watches and tab associations for `thread_id`.
    pub fn remove_thread_watches(&self, thread_id: &str) {
        self.watches
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|_, w| w.thread_id != thread_id);
        let mut tabs = self.tab_threads.lock().unwrap_or_else(|p| p.into_inner());
        for set in tabs.values_mut() {
            set.remove(thread_id);
        }
    }

    /// Handles a relay tab closing: hands any turn watch owned by `tab` to another open tab
    /// connected to the same thread, or keeps it for the server to follow (`NO_TAB`): the turn
    /// runs on in the app-server, and its bounds with it.
    pub fn forget_tab(&self, tab: u64) {
        // Held until the watches are handed over: a successor that closes meanwhile waits here, and then
        // finds the watch it was given. Nothing takes these two locks the other way round.
        let mut tabs = self.tab_threads.lock().unwrap_or_else(|p| p.into_inner());
        tabs.remove(&tab);
        let mut watches = self.watches.lock().unwrap_or_else(|p| p.into_inner());
        for entry in watches.values_mut() {
            if entry.owner_tab == tab {
                entry.owner_tab = tabs
                    .iter()
                    .filter(|(_, set)| set.contains(&entry.thread_id))
                    .map(|(&next_tab, _)| next_tab)
                    .min()
                    .unwrap_or(NO_TAB);
                entry.unfollowed |= entry.owner_tab == NO_TAB;
                entry.watch.repeat_interrupt();
            }
        }
    }

    /// The threads of the turns that lost their last page and are still watched.
    pub fn unfollowed_threads(&self) -> Vec<String> {
        let watches = self.watches.lock().unwrap_or_else(|p| p.into_inner());
        watches.values().filter(|w| w.unfollowed).map(|w| w.thread_id.clone()).collect()
    }

    /// Brings the watch of `turn` up to the items the app-server holds for it: what ran while nobody listened.
    fn reconcile_turn_items(&self, turn: &str, items: &[Value]) {
        let now_ms = self.now_ms();
        let mut watches = self.watches.lock().unwrap_or_else(|p| p.into_inner());
        let Some(entry) = watches.get_mut(turn) else { return };
        for item in items {
            let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
            let id = item.get("id").and_then(Value::as_str).unwrap_or_default();
            if crate::repo_limits::is_tool(kind) {
                entry.watch.on_tool_item(id);
            }
            if kind == "commandExecution" {
                match item.get("status").and_then(Value::as_str) {
                    Some("inProgress") => entry.watch.on_command_running(id, now_ms),
                    Some(_) => entry.watch.on_command_finished(id),
                    None => {}
                }
            }
        }
    }

    /// Gives every turn watch that no tab owns to a follower of the server's own, and returns the
    /// followers to start as `(follower, thread, turn)`.
    fn claim_orphaned_turns(&self) -> Vec<(crate::relay::Shared, String, String)> {
        let mut watches = self.watches.lock().unwrap_or_else(|p| p.into_inner());
        watches
            .values_mut()
            .filter(|entry| entry.owner_tab == NO_TAB)
            .map(|entry| {
                let follower = crate::relay::Shared::default();
                entry.owner_tab = follower.tab_id;
                (follower, entry.thread_id.clone(), entry.turn_id.clone())
            })
            .collect()
    }

    fn owns_a_watch(&self, tab: u64) -> bool {
        self.watches.lock().unwrap_or_else(|p| p.into_inner()).values().any(|w| w.owner_tab == tab)
    }

    /// Returns `(used, limit, resets_at)` for `record`'s chat at the current node time.
    pub fn budget_snapshot(&self, record: &CheckoutRecord, tokens_per_day: u64) -> (u64, u64, u64) {
        let probe = self.probe();
        let now = probe.now_secs();
        let chat = record.chat_key();
        let mut budget = self.budget.lock().unwrap_or_else(|p| p.into_inner());
        budget.set_tokens_per_day(tokens_per_day);
        budget.set_utc_offset(probe.utc_offset_seconds());
        (
            budget.used(&chat, now),
            budget.limit(&chat, now),
            budget.resets_at(now),
        )
    }

    /// Raises `record`'s chat budget by `add` tokens until local midnight; returns `(used, limit, resets_at)`.
    pub fn raise_budget(&self, record: &CheckoutRecord, tokens_per_day: u64, add: u64) -> (u64, u64, u64) {
        let probe = self.probe();
        let now = probe.now_secs();
        let chat = record.chat_key();
        let mut budget = self.budget.lock().unwrap_or_else(|p| p.into_inner());
        budget.set_tokens_per_day(tokens_per_day);
        budget.set_utc_offset(probe.utc_offset_seconds());
        let limit = budget.raise(&chat, add, now);
        (budget.used(&chat, now), limit, budget.resets_at(now))
    }

    /// Checks whether `record`'s chat still has model budget before starting a new `turn/start`.
    pub fn check_budget_before_turn(&self, record: &CheckoutRecord, tokens_per_day: u64) -> Result<(), String> {
        let probe = self.probe();
        let now = probe.now_secs();
        let chat = record.chat_key();
        let mut budget = self.budget.lock().unwrap_or_else(|p| p.into_inner());
        budget.set_tokens_per_day(tokens_per_day);
        budget.set_utc_offset(probe.utc_offset_seconds());
        if budget.exhausted(&chat, now) {
            Err(budget.refusal_message(now))
        } else {
            Ok(())
        }
    }

    /// Feeds a cumulative thread token-usage total into `record`'s chat budget. Records a
    /// `budget80` notice when 80% is crossed for the first time today, and returns `true` when the
    /// chat's budget is now exhausted (100%).
    pub fn add_token_usage(&self, record: &CheckoutRecord, tokens_per_day: u64, cumulative_total: u64) -> bool {
        let thread = record.app_threads.last().map(String::as_str).unwrap_or(&record.thread);
        self.add_token_usage_for_thread(record, thread, tokens_per_day, cumulative_total)
    }

    /// Feeds a cumulative token-usage total for a specific `thread_id` into `record`'s chat budget.
    pub fn add_token_usage_for_thread(
        &self,
        record: &CheckoutRecord,
        thread_id: &str,
        tokens_per_day: u64,
        cumulative_total: u64,
    ) -> bool {
        self.add_token_usage_for_thread_from_live_call(record, thread_id, tokens_per_day, cumulative_total, 0)
    }

    fn add_token_usage_for_thread_from_live_call(
        &self,
        record: &CheckoutRecord,
        thread_id: &str,
        tokens_per_day: u64,
        cumulative_total: u64,
        first_delta: u64,
    ) -> bool {
        let probe = self.probe();
        let now = probe.now_secs();
        let chat = record.chat_key();
        let thread = if thread_id.is_empty() { &record.thread } else { thread_id };
        let (crossed_80, exhausted) = {
            let mut budget = self.budget.lock().unwrap_or_else(|p| p.into_inner());
            budget.set_tokens_per_day(tokens_per_day);
            budget.set_utc_offset(probe.utc_offset_seconds());
            budget.add_with_first_delta(&chat, thread, cumulative_total, now, first_delta);
            (budget.crossed_80(&chat), budget.exhausted(&chat, now))
        };
        if crossed_80 {
            self.record_event_for_record(record, Some(thread), None, RepoEventKind::Budget80);
        }
        exhausted
    }

    /// Synchronises the shared `thread_id -> running` map from `Server`'s `BusyTracker` union across tabs.
    pub fn sync_running_threads(&self, busy_threads: &std::collections::BTreeSet<String>) {
        let mut map = self.running_threads.lock().unwrap_or_else(|p| p.into_inner());
        for val in map.values_mut() {
            *val = false;
        }
        for tid in busy_threads {
            map.insert(tid.clone(), true);
        }
    }

    /// Sets whether `thread_id` currently has a turn running.
    pub fn set_thread_running(&self, thread_id: &str, running: bool) {
        self.running_threads
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(thread_id.to_string(), running);
    }

    /// Whether `thread_id` currently has a turn running.
    pub fn is_thread_running(&self, thread_id: &str) -> bool {
        self.running_threads
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(thread_id)
            .copied()
            .unwrap_or(false)
    }

    /// Records the working directory `cwd` of an app-server thread `thread_id`.
    pub fn record_thread_place(&self, thread_id: &str, cwd: PathBuf) {
        if !thread_id.is_empty() {
            self.thread_places
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(thread_id.to_string(), cwd);
        }
    }

    /// Computes concurrency warnings (§8.1) from the current running threads.
    async fn warnings_for(&self, server: &Server, record: &CheckoutRecord, forge_repo: Option<&ForgeRepo>) -> Vec<String> {
        let running = self
            .running_threads
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let places = self
            .thread_places
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let record_dir = Path::new(&record.dir);
        let records = load_index(&server.config.codex_home);

        let mut same_checkout = running.iter().any(|(tid, &is_running)| {
            if !is_running || record.has_app_thread(tid) || tid.as_str() == record.thread.as_str() {
                return false;
            }
            if places.get(tid).is_some_and(|cwd| same_worktree_dir(cwd, record_dir)) {
                return true;
            }
            records.iter().any(|r| {
                (r.has_app_thread(tid) || r.thread == *tid)
                    && same_worktree_dir(Path::new(&r.dir), record_dir)
            })
        });

        let mut other_checkout_warnings = Vec::new();
        let this_branch = record.branch.as_deref().unwrap_or(&record.base);
        for other in &records {
            if other.repo == record.repo
                && other.thread != record.thread
                && !same_worktree_dir(Path::new(&other.dir), record_dir)
            {
                let is_other_running = other
                    .app_threads
                    .iter()
                    .any(|id| running.get(id).copied().unwrap_or(false))
                    || running.get(&other.thread).copied().unwrap_or(false);
                if is_other_running {
                    let other_branch = other.branch.as_deref().unwrap_or(&other.base);
                    let msg = format!(
                        "{} is also being worked on in another checkout (branch {other_branch}, running). Phone edits stay on {this_branch}.",
                        record.repo
                    );
                    if !other_checkout_warnings.contains(&msg) {
                        other_checkout_warnings.push(msg);
                    }
                }
            }
        }

        if let Some(repo) = forge_repo {
            let remotes = [Some(repo.clone_url.as_str()), repo.public_url.as_deref()]
                .into_iter()
                .flatten()
                .filter_map(normalize_checkout_remote)
                .collect::<Vec<_>>();
            let places: std::collections::BTreeSet<_> = places
                .iter()
                .filter_map(|(id, cwd)| {
                    (running.get(id).copied().unwrap_or(false)
                        && !records.iter().any(|r| r.thread == *id || r.has_app_thread(id))
                        && !same_worktree_dir(cwd, record_dir))
                    .then_some(cwd)
                })
                .collect();
            // The checks are advisory. A disconnected folder or slow Git command must not hold up state.
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                let mut roots = std::collections::BTreeSet::new();
                for cwd in places {
                    let Ok(root) = run_git_checked(server, Some(cwd), &["rev-parse", "--show-toplevel"], false).await else {
                        continue;
                    };
                    let root = PathBuf::from(root.trim_end());
                    if same_worktree_dir(&root, record_dir) {
                        same_checkout = true;
                        continue;
                    }
                    if !roots.insert(root.clone()) {
                        continue;
                    }
                    let configured = run_git_checked(
                        server,
                        Some(&root),
                        &["config", "--get-regexp", r"^remote\.(forge|origin)\.url$"],
                        false,
                    )
                    .await;
                    if !configured.is_ok_and(|configured| {
                        configured
                            .lines()
                            .filter_map(|line| line.split_once(' '))
                            .filter_map(|(_, url)| normalize_checkout_remote(url))
                            .any(|url| remotes.contains(&url))
                    }) {
                        continue;
                    }
                    let branch = run_git_checked(
                        server, Some(&root), &["symbolic-ref", "--short", "--quiet", "HEAD"], false,
                    )
                    .await
                    .map(|branch| branch.trim_end().to_string())
                    .unwrap_or_else(|_| "detached HEAD".to_string());
                    let msg = format!(
                        "{} is also being worked on in another checkout (branch {branch}, running). Phone edits stay on {this_branch}.",
                        record.repo
                    );
                    if !other_checkout_warnings.contains(&msg) {
                        other_checkout_warnings.push(msg);
                    }
                }
            })
            .await;
        }

        let mut warnings = Vec::new();
        if same_checkout {
            warnings.push("Another thread is running in this checkout.".to_string());
        }
        warnings.extend(other_checkout_warnings);
        let on_default = record.branch.as_deref() == Some(record.base.as_str()) || this_branch == record.base;
        if !warnings.is_empty() && on_default {
            warnings.push("Both may push main; /push refuses a non-fast-forward.".to_string());
        }
        warnings
    }
}

fn normalize_checkout_remote(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches('/');
    if url.starts_with("file://") {
        return Some(url.to_string());
    }
    let (authority, path) = if let Some((_, rest)) = url.split_once("://") {
        rest.split_once('/')?
    } else {
        url.split_once(':')?
    };
    let authority = authority.rsplit('@').next()?.to_ascii_lowercase();
    let path = path.trim_start_matches('/').trim_end_matches(".git");
    (!authority.is_empty() && !path.is_empty()).then(|| format!("{authority}/{path}"))
}

fn same_worktree_dir(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// Router for `/api/repos*`, merged into `server::router`.
pub fn routes() -> Router<Arc<Server>> {
    Router::new()
        .route("/api/repos", get(list_repos))
        .route("/api/repos/open", post(open_repo))
        .route("/api/repos/off", post(repo_off))
        .route("/api/repos/notices", get(repo_notices))
        .route("/api/repos/current", get(repo_current))
        .route("/api/repos/state", get(repo_state))
        .route("/api/repos/diff", get(repo_diff))
        .route("/api/repos/log", get(repo_log))
        .route("/api/repos/commit", post(repo_commit))
        .route("/api/repos/push", post(repo_push))
        .route("/api/repos/update", post(repo_update))
        .route("/api/repos/merge", post(repo_merge))
        .route("/api/repos/pr", post(repo_pr))
        .route("/api/repos/main", post(repo_main))
        .route("/api/repos/budget", post(repo_budget))
        .route("/api/repos/access", post(repo_access))
}

fn json_response(status: StatusCode, value: Value) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json")], value.to_string()).into_response()
}

fn service_off_response() -> Response {
    json_response(
        StatusCode::NOT_FOUND,
        json!({ "error": "The repository service is off: run `ragon-admin forge on`." }),
    )
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Root folder for phone checkouts (`$CODEX_HOME/chat-repos`).
pub fn root_dir(codex_home: &Path) -> PathBuf {
    codex_home.join("chat-repos")
}

/// Path of `index.json` under `$CODEX_HOME/chat-repos`.
pub fn index_path(codex_home: &Path) -> PathBuf {
    root_dir(codex_home).join("index.json")
}

/// Path of `current.json` under `$CODEX_HOME/chat-repos`.
pub fn current_repos_path(codex_home: &Path) -> PathBuf {
    root_dir(codex_home).join("current.json")
}

/// Reads `$CODEX_HOME/chat-repos/current.json` (`chat_key -> repo`) to look something up: empty when
/// missing or unreadable. What is saved back comes from `load_current_repos_to_change`.
pub fn load_current_repos(codex_home: &Path) -> HashMap<String, String> {
    let Ok(text) = std::fs::read_to_string(current_repos_path(codex_home)) else {
        return HashMap::new();
    };
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&text) else {
        return HashMap::new();
    };
    map.into_iter()
        .filter_map(|(k, v)| Some((k, v.as_str()?.to_string())))
        .collect()
}

/// Reads the chats' current repositories to save them back whole: empty only when there is no file yet.
fn load_current_repos_to_change(codex_home: &Path) -> std::io::Result<HashMap<String, String>> {
    let read = || match std::fs::read_to_string(current_repos_path(codex_home)) {
        Ok(text) => Ok(serde_json::from_str::<HashMap<String, String>>(&text)?),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(HashMap::new()),
        Err(err) => Err(err),
    };
    read().map_err(|err| unreadable("current.json", &err))
}

/// Atomically writes `$CODEX_HOME/chat-repos/current.json` via a temp file + rename (`0600`).
pub fn save_current_repos(codex_home: &Path, map: &HashMap<String, String>) -> std::io::Result<()> {
    let root = root_dir(codex_home);
    auth::private_dir(&root)?;
    let mut obj = serde_json::Map::new();
    let mut keys: Vec<_> = map.keys().collect();
    keys.sort();
    for k in keys {
        if let Some(v) = map.get(k) {
            obj.insert(k.clone(), Value::String(v.clone()));
        }
    }
    let text = serde_json::to_string_pretty(&Value::Object(obj)).map_err(std::io::Error::other)?;
    auth::write_private(&current_repos_path(codex_home), &text)
}

/// Counts `git status --porcelain` lines in `checkout_dir` synchronously without returning any path or name.
pub fn count_porcelain_lines_sync(server: &Server, checkout_dir: &Path) -> u32 {
    if !checkout_dir.exists() {
        return 0;
    }
    // The agent can write the checkout's own git config and this runs outside the sandbox, so the
    // command is ragon_safegit's (every program-naming key pinned, the checkout's driver names
    // blanked, a hung git killed after ten seconds), run in a clean environment.
    let Ok(mut cmd) = ragon_safegit::command(checkout_dir, &["status", "--porcelain"]) else { return 0 };
    cmd.env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        cmd.env("PATH", path);
    }
    // Without SYSTEMROOT Windows sockets do not start, and git reaches no forge.
    #[cfg(windows)]
    for name in ["SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    cmd.env("HOME", &server.config.codex_home);
    cmd.env("LANG", "C");
    cmd.env("LC_ALL", "C");
    ragon_safegit::apply_env(&mut cmd);
    let Ok(output) = ragon_safegit::run(cmd, Duration::from_secs(10)) else {
        return 0;
    };
    if !output.status.success() {
        return 0;
    }
    let buf = output.stdout;
    buf.split(|&b| b == b'\n').filter(|line| !line.is_empty()).count() as u32
}

/// Reads `$CODEX_HOME/chat-repos/index.json` to look something up: empty when missing or unreadable,
/// without the records that cannot be read. What is saved back comes from `load_index_to_change`.
pub fn load_index(codex_home: &Path) -> Vec<CheckoutRecord> {
    let Ok(text) = std::fs::read_to_string(index_path(codex_home)) else { return Vec::new() };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&text) else { return Vec::new() };
    items.iter().filter_map(CheckoutRecord::from_json).collect()
}

/// Reads the index to save it back whole: empty only when there is no file yet. Anything else that
/// cannot be read is an error, or the save would erase the checkouts it hides.
fn load_index_to_change(codex_home: &Path) -> std::io::Result<Vec<CheckoutRecord>> {
    let read = || {
        let text = match std::fs::read_to_string(index_path(codex_home)) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err),
        };
        let items: Vec<Value> = serde_json::from_str(&text)?;
        items
            .iter()
            .map(|item| CheckoutRecord::from_json(item).ok_or_else(|| std::io::Error::other("a record in it is damaged")))
            .collect()
    };
    read().map_err(|err| unreadable("index.json", &err))
}

/// The error for a file under `chat-repos/` that is left as it is because it cannot be read.
fn unreadable(name: &str, err: &std::io::Error) -> std::io::Error {
    std::io::Error::new(err.kind(), format!("chat-repos/{name} cannot be read, so it was not changed: {err}"))
}

/// Atomically writes `$CODEX_HOME/chat-repos/index.json` via a temp file + rename (`0600`).
pub fn save_index(codex_home: &Path, records: &[CheckoutRecord]) -> std::io::Result<()> {
    let root = root_dir(codex_home);
    auth::private_dir(&root)?;
    let array: Vec<Value> = records.iter().map(CheckoutRecord::to_json).collect();
    let text = serde_json::to_string_pretty(&array).map_err(std::io::Error::other)?;
    auth::write_private(&index_path(codex_home), &text)
}

/// Checks whether `cwd` is an existing checkout recorded in `$CODEX_HOME/chat-repos/index.json`:
/// its canonical path must lie strictly under canonical `$CODEX_HOME/chat-repos/` and equal the
/// canonical `dir` of a record in `index.json`. Returns `Some(read_only)` when matched.
pub fn repo_checkout(codex_home: &Path, cwd: &Path) -> Option<bool> {
    let (Ok(root), Ok(cwd)) = (root_dir(codex_home).canonicalize(), cwd.canonicalize()) else {
        return None;
    };
    if !cwd.is_dir() || !cwd.starts_with(&root) || cwd == root {
        return None;
    }
    load_index(codex_home)
        .into_iter()
        .find(|record| Path::new(&record.dir).canonicalize().ok().as_ref() == Some(&cwd))
        .map(|record| record.read_only)
}

/// Whether `cwd` is an existing checkout recorded in `$CODEX_HOME/chat-repos/index.json`.
pub fn is_repo_checkout(codex_home: &Path, cwd: &Path) -> bool {
    repo_checkout(codex_home, cwd).is_some()
}

/// Returns the recorded checkout `dir` for `thread_id` when `thread_id` is in `app_threads` of a
/// valid checkout under `$CODEX_HOME/chat-repos/`.
pub fn repo_thread_cwd(codex_home: &Path, thread_id: &str) -> Option<String> {
    if thread_id.is_empty() {
        return None;
    }
    let root = root_dir(codex_home).canonicalize().ok()?;
    for record in load_index(codex_home) {
        if record.has_app_thread(thread_id) {
            let dir = Path::new(&record.dir);
            if let Ok(canon) = dir.canonicalize()
                && canon.is_dir()
                && canon.starts_with(&root)
                && canon != root
            {
                return Some(record.dir);
            }
        }
    }
    None
}

/// The repository of the released checkout (§3.4: the record is there, the folder is not) that
/// `thread_id` belongs to.
pub fn released_repo_of(codex_home: &Path, thread_id: &str) -> Option<String> {
    load_index(codex_home).into_iter().find(|r| r.has_app_thread(thread_id) && !has_worktree(r)).map(|r| r.repo)
}

/// Whether `thread_id` is recorded in `app_threads` on a checkout in `$CODEX_HOME/chat-repos/index.json`.
pub fn is_repo_thread(codex_home: &Path, thread_id: &str) -> bool {
    repo_thread_cwd(codex_home, thread_id).is_some()
        || (!thread_id.is_empty() && load_index(codex_home).iter().any(|record| record.has_app_thread(thread_id)))
}

/// Appends `thread_id` to `app_threads` on the checkout record in `$CODEX_HOME/chat-repos/index.json`
/// whose `dir` matches `cwd` (after canonicalisation when the folder exists on disk), writing the index whole.
pub fn record_app_thread(codex_home: &Path, cwd: &Path, thread_id: &str) -> std::io::Result<bool> {
    if thread_id.is_empty() {
        return Ok(false);
    }
    let mut records = load_index_to_change(codex_home)?;
    if !is_repo_checkout(codex_home, cwd) {
        return Ok(false);
    }
    let canonical = cwd.canonicalize().ok();
    let mut matched = false;
    let mut changed = false;
    for record in &mut records {
        let matches = Path::new(&record.dir) == cwd
            || (canonical.is_some() && Path::new(&record.dir).canonicalize().ok() == canonical);
        if matches {
            matched = true;
            if !record.has_app_thread(thread_id) {
                record.app_threads.push(thread_id.to_string());
                changed = true;
            }
        }
    }
    if changed {
        save_index(codex_home, &records)?;
    }
    Ok(matched)
}

/// Checks whether `name` has the syntax `<org>/<repo>` and is not a URL or filesystem path.
pub fn valid_repo_name(name: &str) -> bool {
    if name.is_empty()
        || name.contains("://")
        || name.starts_with('/')
        || name.starts_with('~')
        || name.contains('\\')
        || name.contains('\0')
    {
        return false;
    }
    let mut parts = name.split('/');
    let (Some(org), Some(repo), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let valid_part = |seg: &str| {
        !seg.is_empty()
            && seg != "."
            && seg != ".."
            && seg.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    valid_part(org) && valid_part(repo)
}

/// Checks whether `thread` is an 8-character lowercase hexadecimal identifier.
pub fn valid_thread_id(thread: &str) -> bool {
    thread.len() == 8 && thread.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Checks whether `rel` is a safe relative path inside a worktree (not absolute, no `..`).
pub fn valid_worktree_rel_path(rel: &str) -> bool {
    if rel.is_empty() || rel.starts_with('/') || rel.starts_with('~') || rel.contains('\0') {
        return false;
    }
    let path = Path::new(rel);
    if path.is_absolute() {
        return false;
    }
    for comp in path.components() {
        match comp {
            Component::Normal(part) => {
                if part.is_empty() {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

/// Resolves `(device_label, nonce_caller_id)` and refuses any `watch`-scoped device with 403.
fn require_control_caller_with_session(server: &Server, headers: &HeaderMap) -> Result<(String, String), Response> {
    // A phone's `/push` and `/merge`: the chat bridge's binding key, verified by the guard, acts for
    // the account this node serves, as its owner would at the keyboard.
    if server.binding_caller(headers) {
        return Ok(("phone-bridge".to_string(), server.binding_caller_id(headers)));
    }
    if server.owner_session(headers) {
        let session_tok = server.session_token(headers).unwrap_or("");
        let session_id = format!("session:{}", auth::sha256_hex(session_tok));
        return Ok(("owner".to_string(), session_id));
    }
    let Some(device) = auth::device_for_cookie(&server.config.state_dir, header_str(headers, header::COOKIE)) else {
        return Err(json_response(StatusCode::UNAUTHORIZED, json!({ "error": "not signed in" })));
    };
    if device.scope == auth::Scope::Watch {
        return Err(json_response(
            StatusCode::FORBIDDEN,
            json!({ "error": "This device has watch scope only; repository access requires control scope." }),
        ));
    }
    let nonce_id = format!("device:{}", device.id);
    Ok((device.id, nonce_id))
}

/// Resolves the caller's device identifier and refuses any `watch`-scoped device with 403.
fn require_control_caller(server: &Server, headers: &HeaderMap) -> Result<String, Response> {
    require_control_caller_with_session(server, headers).map(|(device, _)| device)
}

fn forge_base_url(server: &Server) -> String {
    server
        .forge_url()
        .as_deref()
        .unwrap_or(DEFAULT_FORGE_URL)
        .trim_end_matches('/')
        .to_string()
}

fn read_phone_token(state_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(state_dir.join(TOKEN_FILE)).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Parses an `http://host:port` base URL into `(connect_addr, host_header)`.
/// Refuses `https://` and any other scheme or path suffix.
pub fn parse_http_base_url(base_url: &str) -> Result<(String, String), String> {
    let trimmed = base_url.trim().trim_end_matches('/');
    let Some(rest) = trimmed.strip_prefix("http://") else {
        return Err("forge URL must use http://".to_string());
    };
    if rest.is_empty() || rest.contains('/') || rest.contains('@') || rest.contains('?') || rest.contains('#') {
        return Err("forge URL must be http://host:port with no path or credentials".to_string());
    }
    let host_header = rest.to_string();
    let connect_addr = if rest.starts_with('[') {
        if rest.contains("]:") {
            rest.to_string()
        } else {
            format!("{rest}:80")
        }
    } else if rest.contains(':') {
        rest.to_string()
    } else {
        format!("{rest}:80")
    };
    Ok((connect_addr, host_header))
}

/// Performs an HTTP/1.1 `GET` to the forge with `Authorization: token <token>` and `Connection: close`.
/// Never includes `token` in any error message.
pub async fn forge_get(base_url: &str, path_and_query: &str, token: &str, timeout: Duration) -> Result<(u16, Vec<u8>), String> {
    let (connect_addr, host_header) = parse_http_base_url(base_url)?;
    let path = if path_and_query.starts_with('/') {
        path_and_query.to_string()
    } else {
        format!("/{path_and_query}")
    };
    tokio::time::timeout(timeout, async move {
        let mut stream = TcpStream::connect(&connect_addr)
            .await
            .map_err(|_| format!("could not connect to forge at {connect_addr}"))?;
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {host_header}\r\nAuthorization: token {token}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .await
            .map_err(|_| "failed to send request to forge".to_string())?;
        read_forge_response(&mut stream).await
    })
    .await
    .map_err(|_| "forge request timed out".to_string())?
}

/// Performs an HTTP/1.1 `POST` with a JSON body to the forge with `Authorization: token <token>`
/// and `Connection: close`. Never includes `token` in any error message.
pub async fn forge_post(
    base_url: &str,
    path_and_query: &str,
    token: &str,
    body_json: &Value,
    timeout: Duration,
) -> Result<(u16, Vec<u8>), String> {
    let (connect_addr, host_header) = parse_http_base_url(base_url)?;
    let path = if path_and_query.starts_with('/') {
        path_and_query.to_string()
    } else {
        format!("/{path_and_query}")
    };
    let payload = body_json.to_string();
    tokio::time::timeout(timeout, async move {
        let mut stream = TcpStream::connect(&connect_addr)
            .await
            .map_err(|_| format!("could not connect to forge at {connect_addr}"))?;
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: {host_header}\r\nAuthorization: token {token}\r\nAccept: application/json\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        stream
            .write_all(request.as_bytes())
            .await
            .map_err(|_| "failed to send request to forge".to_string())?;
        read_forge_response(&mut stream).await
    })
    .await
    .map_err(|_| "forge request timed out".to_string())?
}

async fn read_forge_response(
    stream: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<(u16, Vec<u8>), String> {
    let mut raw = Vec::new();
    // Read one extra byte to distinguish an exact-limit reply from an oversized one.
    stream
        .take(MAX_FORGE_RESPONSE_BYTES as u64 + 1)
        .read_to_end(&mut raw)
        .await
        .map_err(|_| "failed to read response from forge".to_string())?;
    if raw.len() > MAX_FORGE_RESPONSE_BYTES {
        return Err("response from forge is too large".to_string());
    }
    parse_http_response(&raw)
}

/// Parses a raw HTTP/1.1 response supporting both `Content-Length` and `Transfer-Encoding: chunked`.
pub fn parse_http_response(raw: &[u8]) -> Result<(u16, Vec<u8>), String> {
    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err("incomplete HTTP header from forge".to_string());
    };
    let head = String::from_utf8_lossy(&raw[..split]);
    let body = &raw[split + 4..];
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or_else(|| "missing status line".to_string())?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| crate::ascii_uint::<u16>(s))
        .ok_or_else(|| "invalid status code from forge".to_string())?;

    let mut chunked = false;
    let mut content_length: Option<usize> = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            } else if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = crate::ascii_uint::<usize>(value.trim());
            }
        }
    }

    if chunked {
        decode_chunked(body).map(|body| (status, body))
    } else if let Some(len) = content_length {
        if body.len() < len {
            return Err("truncated HTTP body from forge".to_string());
        }
        Ok((status, body[..len].to_vec()))
    } else {
        Ok((status, body.to_vec()))
    }
}

/// Decodes a chunked body; a body that ends before its last (zero-size) chunk is an error.
fn decode_chunked(mut input: &[u8]) -> Result<Vec<u8>, String> {
    let truncated = || "truncated chunked HTTP body from forge".to_string();
    let mut out = Vec::new();
    loop {
        let end = input
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(truncated)?;
        let header = String::from_utf8_lossy(&input[..end]);
        let size_hex = header.split(';').next().unwrap_or("").trim();
        let size = crate::ascii_hex_u64(size_hex)
            .and_then(|size| usize::try_from(size).ok())
            .ok_or_else(|| "invalid chunk size from forge".to_string())?;
        input = &input[end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if input.len() < size {
            return Err(truncated());
        }
        out.extend_from_slice(&input[..size]);
        input = &input[size..];
        if input.starts_with(b"\r\n") {
            input = &input[2..];
        }
    }
}

/// Checks that `[chat_repos] enabled` is true, the phone token exists, and `GET /api/v1/version`
/// answers HTTP 200 within 3 seconds. Returns `(settings, base_url, token)` or a 404 response.
async fn ensure_service_ready(server: &Server) -> Result<(ChatReposSettings, String, String), Response> {
    let settings = ChatReposSettings::load_from(server.config.user_config.as_deref());
    if !settings.enabled {
        return Err(service_off_response());
    }
    let Some(token) = read_phone_token(&server.config.state_dir) else {
        return Err(service_off_response());
    };
    let base_url = forge_base_url(server);
    match forge_get(&base_url, "/api/v1/version", &token, VERSION_TIMEOUT).await {
        Ok((200, _)) => Ok((settings, base_url, token)),
        _ => Err(service_off_response()),
    }
}

/// Fetches all pages from `GET /api/v1/repos/search?limit=50&page=N`.
/// `allow_file` lets a stand-in forge's `file://` clone URLs through (tests only, `set_allow_file_protocol`).
pub async fn fetch_forge_repos(base_url: &str, token: &str, allow_file: bool) -> Result<Vec<ForgeRepo>, String> {
    let mut all = Vec::new();
    let mut page_size = 0usize;
    for page in 1usize.. {
        let path = format!("/api/v1/repos/search?limit=50&page={page}");
        let (status, body) = forge_get(base_url, &path, token, FORGE_TIMEOUT).await?;
        if status != 200 {
            return Err(format!("forge returned HTTP {status} for repository search"));
        }
        let parsed: Value = serde_json::from_slice(&body).map_err(|_| "forge returned invalid JSON".to_string())?;
        let items = parsed
            .get("data")
            .and_then(Value::as_array)
            .or_else(|| parsed.as_array())
            .ok_or_else(|| "forge search response missing data array".to_string())?;
        let count = items.len();
        for item in items {
            if let Some(repo) = parse_forge_repo(base_url, item, allow_file) {
                all.push(repo);
            }
        }
        // A forge may cap pages below the 50 asked for: only an empty or a shorter page is the last.
        page_size = page_size.max(count);
        if count == 0 || count < page_size {
            break;
        }
    }
    Ok(all)
}

fn parse_forge_repo(base_url: &str, item: &Value, allow_file: bool) -> Option<ForgeRepo> {
    let full_name = item
        .get("full_name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            let owner = item.get("owner")?.get("login")?.as_str()?;
            let name = item.get("name")?.as_str()?;
            Some(format!("{owner}/{name}"))
        })?;
    if !valid_repo_name(&full_name) {
        return None;
    }
    let default_branch = item
        .get("default_branch")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("main")
        .to_string();
    let pushed_at = item
        .get("updated_at")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let private = item.get("private").and_then(Value::as_bool).unwrap_or(false);
    let archived = item.get("archived").and_then(Value::as_bool).unwrap_or(false);
    let mirror = item.get("mirror").and_then(Value::as_bool).unwrap_or(false);
    let can_push = item
        .get("permissions")
        .and_then(|p| p.get("push"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let read_only = archived || !can_push;
    // The clone URL is always the forge's own address that this service talks to: the one the API
    // reports follows the forge's ROOT_URL (the node's name, through `ragon web`'s `/forge/`), and a
    // listing must never send a clone anywhere else (§0 decision 2). A stand-in's `file://` URL is
    // taken only when tests allowed the file protocol.
    let clone_url = match item.get("clone_url").and_then(Value::as_str) {
        Some(url) if allow_file && url.starts_with("file://") => url.to_string(),
        _ => format!("{}/{full_name}.git", base_url.trim_end_matches('/')),
    };
    Some(ForgeRepo {
        repo: full_name,
        default_branch,
        pushed_at,
        private,
        archived,
        mirror,
        read_only,
        clone_url,
        public_url: item.get("html_url").and_then(Value::as_str).map(str::to_string),
    })
}

/// Strips any `user:pass@` userinfo from an `http://` or `https://` URL so credentials are never
/// stored in `remote.origin.url`.
pub fn strip_url_credentials(url: &str) -> String {
    for prefix in ["http://", "https://"] {
        if let Some(rest) = url.strip_prefix(prefix) {
            let authority_end = rest.find('/').unwrap_or(rest.len());
            let authority = &rest[..authority_end];
            if let Some(at) = authority.rfind('@') {
                return format!("{prefix}{}{}", &authority[at + 1..], &rest[authority_end..]);
            }
        }
    }
    url.to_string()
}

/// Returns the cached repository listing (up to 60s old) or fetches a fresh one from the forge.
async fn get_or_fetch_listing(server: &Server, base_url: &str, token: &str) -> Result<Vec<ForgeRepo>, String> {
    let mut guard = server.chat_repos.listing.lock().await;
    if let Some(cached) = guard.as_ref()
        && cached.forge_url == base_url
        && cached.at.elapsed() < LISTING_TTL
    {
        return Ok(cached.repos.clone());
    }
    let allow_file = server.chat_repos.allow_file_protocol.load(std::sync::atomic::Ordering::Relaxed);
    let repos = fetch_forge_repos(base_url, token, allow_file).await?;
    *guard = Some(CachedListing {
        at: Instant::now(),
        forge_url: base_url.to_string(),
        repos: repos.clone(),
    });
    Ok(repos)
}

/// Prepares the `0700` `GIT_ASKPASS` script and empty hooks folder in `state_dir` for `DEFAULT_FORGE_URL`.
pub fn ensure_git_helpers(state_dir: &Path) -> std::io::Result<(PathBuf, PathBuf)> {
    ensure_git_helpers_for_forge(state_dir, DEFAULT_FORGE_URL)
}

/// Prepares the `0700` `GIT_ASKPASS` script and empty hooks folder in `state_dir` restricted to `forge_url`.
/// The script reads `<state_dir>/forge-phone-token` at runtime, never embeds the token, and answers
/// only prompts that contain the forge's exact `http://host:port`.
pub fn ensure_git_helpers_for_forge(state_dir: &Path, forge_url: &str) -> std::io::Result<(PathBuf, PathBuf)> {
    auth::private_dir(state_dir)?;
    let hooks_dir = state_dir.join(EMPTY_HOOKS_DIR);
    auth::private_dir(&hooks_dir)?;

    let forge_base = forge_url.trim().trim_end_matches('/');
    // Git asks `Username for 'http://host:port': ` then `Password for
    // 'http://ragon-phone@host:port': `; the closing quote keeps `host:32001` from passing as
    // `host:3200`.
    let with_user = match forge_base.split_once("://") {
        Some((scheme, rest)) => format!("{scheme}://ragon-phone@{rest}"),
        None => format!("ragon-phone@{forge_base}"),
    };
    let askpass_path = state_dir.join(ASKPASS_SCRIPT);
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\n*\"'{forge_base}'\"*|*\"'{forge_base}/\"*|*\"'{with_user}'\"*|*\"'{with_user}/\"*) ;;\n*) exit 1 ;;\nesac\ncase \"$1\" in\nUsername*) printf 'ragon-phone\\n' ;;\n*) tr -d '\\r\\n' < \"$(dirname \"$0\")/{TOKEN_FILE}\"; printf '\\n' ;;\nesac\n"
    );
    if std::fs::read_to_string(&askpass_path).ok().as_deref() != Some(script.as_str()) {
        auth::write_private(&askpass_path, &script)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&askpass_path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok((askpass_path, hooks_dir))
}

fn git_subcommand_name<'a>(args: &'a [&'a str]) -> &'a str {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i];
        if matches!(
            arg,
            "-c" | "-C" | "--git-dir" | "--work-tree" | "--namespace" | "--super-prefix" | "--config-env"
        ) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        return arg;
    }
    "git"
}

fn build_git_command(
    server: &Server,
    cwd: Option<&Path>,
    args: &[&str],
    with_askpass: bool,
) -> Result<Command, String> {
    let base_url = forge_base_url(server);
    let (askpass, hooks_dir) =
        ensure_git_helpers_for_forge(&server.config.state_dir, &base_url).map_err(|e| e.to_string())?;
    let hooks_arg = format!("core.hooksPath={}", hooks_dir.display());

    let mut cmd = Command::from(ragon_safegit::programs::start("git").into_program().map_err(|e| e.to_string())?);
    cmd.env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        cmd.env("PATH", path);
    }
    // Without SYSTEMROOT Windows sockets do not start, and git reaches no forge.
    #[cfg(windows)]
    for name in ["SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    cmd.env("HOME", &server.config.codex_home);
    cmd.env("LANG", "C");
    cmd.env("LC_ALL", "C");
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    for (name, value) in ragon_safegit::FIXED_ENV {
        cmd.env(name, value);
    }
    if with_askpass {
        cmd.env("GIT_ASKPASS", &askpass);
    }
    // A checkout's config is the agent's to write and this runs outside the sandbox: pin every
    // key that executes a program (ragon_safegit), then the empty hooks folder.
    cmd.args(ragon_safegit::config_args(cwd));
    cmd.arg("-c").arg(&hooks_arg);
    if server.chat_repos.allow_file_protocol.load(std::sync::atomic::Ordering::Relaxed) {
        cmd.arg("-c").arg("protocol.file.allow=always");
    }
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.args(ragon_safegit::safe_flags(args));
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    cmd.kill_on_drop(true);
    Ok(cmd)
}

#[cfg(windows)]
mod git_job {
    use std::ffi::c_void;

    #[repr(C)]
    struct BasicLimits {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    struct ExtendedLimits {
        basic: BasicLimits,
        io_counters: [u64; 6],
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attrs: *const c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const c_void, len: u32) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn TerminateJobObject(job: *mut c_void, exit_code: u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    const EXTENDED_LIMIT_CLASS: i32 = 9;
    const KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    /// Holds a Windows Job Object around a spawned `git` command so timeouts kill the whole tree
    /// (`cmd\git.exe` -> `mingw64\bin\git.exe` -> `git-remote-http.exe`), releasing stdio pipes.
    pub struct Guard(*mut c_void);

    // SAFETY: Win32 job object handles are process-wide kernel handles safe to close from any thread.
    unsafe impl Send for Guard {}
    // SAFETY: the same, for the calls on a shared reference: the request's future holds one.
    unsafe impl Sync for Guard {}

    impl Guard {
        /// Start `cmd` suspended, put it in the job and only then let it run, so that nothing it
        /// starts is outside. Fails, and ends the program before it ran, when Windows refuses.
        pub fn spawn(
            cmd: &mut tokio::process::Command,
        ) -> std::io::Result<(tokio::process::Child, Self)> {
            const CREATE_SUSPENDED: u32 = 0x4;
            cmd.creation_flags(CREATE_SUSPENDED);
            let mut child = cmd.spawn()?;
            let started = match Self::attach(&child) {
                Some(job) => child
                    .id()
                    .ok_or_else(|| std::io::Error::other("git ended before it could run"))
                    .and_then(ragon_safegit::resume)
                    .map(|()| job),
                None => Err(std::io::Error::other("git could not be put in a job")),
            };
            match started {
                Ok(job) => Ok((child, job)),
                Err(error) => {
                    let _ = child.start_kill();
                    Err(error)
                }
            }
        }

        fn attach(child: &tokio::process::Child) -> Option<Self> {
            let process = child.raw_handle()?;
            // SAFETY: null security attributes and unnamed job object; handle checked before use.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return None;
                }
                let mut info: ExtendedLimits = std::mem::zeroed();
                info.basic.limit_flags = KILL_ON_JOB_CLOSE;
                let set = SetInformationJobObject(
                    job,
                    EXTENDED_LIMIT_CLASS,
                    (&raw const info).cast(),
                    std::mem::size_of::<ExtendedLimits>() as u32,
                );
                if set == 0 || AssignProcessToJobObject(job, process) == 0 {
                    CloseHandle(job);
                    return None;
                }
                Some(Self(job))
            }
        }

        pub fn terminate(&self) {
            // SAFETY: `self.0` is a valid job handle owned by `Self`.
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: `self.0` was returned by `CreateJobObjectW` and is closed once here.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Runs `git` with a clean environment (`PATH`, `HOME`, `LANG=C`, `GIT_TERMINAL_PROMPT=0`,
/// `GIT_ASKPASS`), `-c core.hooksPath=<empty>`, no inherited `GIT_*` variables, and a per-command
/// timeout (300 s for `clone`/`fetch`/`push`, 60 s otherwise; killed on expiry).
async fn run_git(
    server: &Server,
    cwd: Option<&Path>,
    args: &[&str],
    with_askpass: bool,
) -> Result<std::process::Output, String> {
    let subcommand = git_subcommand_name(args);
    let timeout_dur = server.chat_repos.probe().git_timeout(subcommand);
    let mut cmd = build_git_command(server, cwd, args, with_askpass)?;
    #[cfg(not(windows))]
    let child = cmd.spawn().map_err(|e| format!("failed to run git {subcommand}: {e}"))?;
    #[cfg(windows)]
    let (child, job) = git_job::Guard::spawn(&mut cmd)
        .map_err(|e| format!("failed to run git {subcommand}: {e}"))?;
    match tokio::time::timeout(timeout_dur, child.wait_with_output()).await {
        Ok(Ok(output)) => Ok(output),
        Ok(Err(e)) => Err(format!("failed to run git {subcommand}: {e}")),
        Err(_) => {
            #[cfg(windows)]
            job.terminate();
            Err(format!("git {subcommand} timed out after {}s", timeout_dur.as_secs()))
        }
    }
}

fn sanitize_error(text: &str, state_dir: &Path) -> String {
    if let Some(token) = read_phone_token(state_dir)
        && !token.is_empty()
    {
        return text.replace(&token, "[redacted]");
    }
    text.to_string()
}

async fn run_git_checked(
    server: &Server,
    cwd: Option<&Path>,
    args: &[&str],
    with_askpass: bool,
) -> Result<String, String> {
    let output = run_git(server, cwd, args, with_askpass).await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = if !stderr.trim().is_empty() { stderr.trim() } else { stdout.trim() };
        return Err(sanitize_error(detail, &server.config.state_dir));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Runs a `git diff` command while reading at most `MAX_DIFF_OUTPUT_BYTES` (1 MiB) of stdout.
/// If the output exceeds 1 MiB, stops reading, kills the child process, and appends
/// `"(cut: open the file to see all)"`.
async fn run_git_diff_capped(
    server: &Server,
    cwd: &Path,
    args: &[&str],
    require_zero_exit: bool,
) -> Result<String, String> {
    let subcommand = git_subcommand_name(args);
    let timeout_dur = server.chat_repos.probe().git_timeout(subcommand);
    let mut cmd = build_git_command(server, Some(cwd), args, false)?;
    #[cfg(not(windows))]
    let mut child = cmd.spawn().map_err(|e| format!("failed to run git {subcommand}: {e}"))?;
    #[cfg(windows)]
    let (mut child, job) = git_job::Guard::spawn(&mut cmd)
        .map_err(|e| format!("failed to run git {subcommand}: {e}"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("missing stdout from git {subcommand}"))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| format!("missing stderr from git {subcommand}"))?;
    // stderr is read alongside stdout: git blocks on a full stderr pipe before it closes stdout.
    let stderr_task = tokio::spawn(async move {
        let mut kept = Vec::new();
        let _ = (&mut stderr).take(65_536).read_to_end(&mut kept).await;
        let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
        kept
    });

    let read_res = tokio::time::timeout(timeout_dur, async {
        let mut buf = Vec::new();
        (&mut stdout)
            .take((MAX_DIFF_OUTPUT_BYTES + 1) as u64)
            .read_to_end(&mut buf)
            .await
            .map_err(|e| format!("failed to read git {subcommand} output: {e}"))?;
        if buf.len() > MAX_DIFF_OUTPUT_BYTES {
            #[cfg(windows)]
            job.terminate();
            let _ = child.kill().await;
            let _ = child.wait().await;
            buf.truncate(MAX_DIFF_OUTPUT_BYTES);
            // Drop only a character the cut split; a byte that is not UTF-8 earlier on (a Latin-1
            // file) is the lossy conversion's, not a reason to drop everything after it.
            if let Some(back) = buf.iter().rev().take(4).position(|byte| byte & 0xC0 != 0x80) {
                let lead = buf.len() - 1 - back;
                let width = match buf[lead] {
                    0xC0..=0xDF => 2,
                    0xE0..=0xEF => 3,
                    0xF0..=0xF7 => 4,
                    _ => 1,
                };
                if lead + width > buf.len() {
                    buf.truncate(lead);
                }
            }
            let mut text = String::from_utf8_lossy(&buf).into_owned();
            text.push_str(DIFF_CUT_SUFFIX);
            return Ok(text);
        }
        let status = child
            .wait()
            .await
            .map_err(|e| format!("failed to wait for git {subcommand}: {e}"))?;
        if require_zero_exit && !status.success() {
            let err_buf = stderr_task.await.unwrap_or_default();
            let stderr_s = String::from_utf8_lossy(&err_buf);
            let stdout_s = String::from_utf8_lossy(&buf);
            let detail = if !stderr_s.trim().is_empty() {
                stderr_s.trim()
            } else {
                stdout_s.trim()
            };
            return Err(sanitize_error(detail, &server.config.state_dir));
        }
        Ok(String::from_utf8_lossy(&buf).into_owned())
    })
    .await;

    match read_res {
        Ok(res) => res,
        Err(_) => {
            #[cfg(windows)]
            job.terminate();
            let _ = child.kill().await;
            Err(format!("git {subcommand} timed out after {}s", timeout_dur.as_secs()))
        }
    }
}

/// `GET /api/repos`: the forge's repositories visible to the phone token, cached for 60 seconds.
async fn list_repos(State(server): State<Arc<Server>>, headers: HeaderMap) -> Response {
    let caller_device = match require_control_caller(&server, &headers) {
        Ok(device) => device,
        Err(resp) => return resp,
    };
    let (_settings, base_url, token) = match ensure_service_ready(&server).await {
        Ok(ready) => ready,
        Err(resp) => return resp,
    };
    let repos = match get_or_fetch_listing(&server, &base_url, &token).await {
        Ok(repos) => repos,
        Err(err) => {
            return json_response(
                StatusCode::BAD_GATEWAY,
                json!({ "error": sanitize_error(&err, &server.config.state_dir) }),
            );
        }
    };
    let index = load_index(&server.config.codex_home);
    let items: Vec<Value> = repos
        .iter()
        .map(|r| {
            let checkouts: Vec<String> = index
                .iter()
                .filter(|c| c.repo == r.repo && c.device == caller_device && has_worktree(c))
                .map(|c| c.thread.clone())
                .collect();
            json!({
                "repo": r.repo,
                "default_branch": r.default_branch,
                "pushed_at": r.pushed_at,
                "private": r.private,
                "archived": r.archived,
                "mirror": r.mirror,
                "read_only": r.read_only,
                "checkouts": checkouts,
            })
        })
        .collect();
    json_response(StatusCode::OK, Value::Array(items))
}

/// `POST /api/repos/open`: opens or reuses a worktree for `{repo, bridge, chat, thread?}`.
async fn open_repo(State(server): State<Arc<Server>>, headers: HeaderMap, body: Bytes) -> Response {
    let caller_device = match require_control_caller(&server, &headers) {
        Ok(device) => device,
        Err(resp) => return resp,
    };
    let (settings, base_url, token) = match ensure_service_ready(&server).await {
        Ok(ready) => ready,
        Err(resp) => return resp,
    };
    let Ok(request) = serde_json::from_slice::<Value>(&body) else {
        return json_response(StatusCode::BAD_REQUEST, json!({ "error": "send JSON {repo, bridge, chat, thread?}" }));
    };
    let repo_name = request.get("repo").and_then(Value::as_str).unwrap_or("").trim();
    let bridge = request.get("bridge").and_then(Value::as_str).unwrap_or("").trim();
    let chat = request.get("chat").and_then(Value::as_str).unwrap_or("").trim();
    let requested_thread = request
        .get("thread")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if !valid_repo_name(repo_name) {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid repository name: expected <org>/<name>, never a URL or path." }),
        );
    }
    if !KNOWN_BRIDGES.contains(&bridge) {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "Unknown bridge: must be signal, matrix, telegram, discord, or web." }),
        );
    }
    if bridge != "web" && !settings.bridges.iter().any(|b| b == bridge) {
        return json_response(
            StatusCode::FORBIDDEN,
            json!({ "error": format!("Bridge `{bridge}` is not enabled in [chat_repos] bridges.") }),
        );
    }
    if chat.is_empty() {
        return json_response(StatusCode::BAD_REQUEST, json!({ "error": "chat is required" }));
    }
    if let Some(tid) = requested_thread
        && !valid_thread_id(tid)
    {
        return json_response(StatusCode::BAD_REQUEST, json!({ "error": "invalid thread id" }));
    }

    let listing = match get_or_fetch_listing(&server, &base_url, &token).await {
        Ok(repos) => repos,
        Err(err) => {
            return json_response(
                StatusCode::BAD_GATEWAY,
                json!({ "error": sanitize_error(&err, &server.config.state_dir) }),
            );
        }
    };
    let Some(forge_repo) = listing.iter().find(|r| r.repo == repo_name).cloned() else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": format!("Repository `{repo_name}` is not in the forge listing.") }),
        );
    };

    // Before this repository's mutex: an idle checkout may be another repository's, and no request
    // waits for one mutex while it holds another.
    let records = load_index(&server.config.codex_home);
    let asked = records.iter().find(|r| {
        r.repo == forge_repo.repo && requested_thread.map_or(r.bridge == bridge && r.chat == chat, |tid| r.thread == tid)
    });
    if asked.map_or(requested_thread.is_none(), |r| !has_worktree(r)) {
        let open = records.iter().filter(|r| has_worktree(r)).count();
        if settings.max_checkouts > 0 && open >= settings.max_checkouts {
            release_idle_checkouts(&server, &settings, &listing, records, open + 1 - settings.max_checkouts).await;
        }
    }

    // Lock order is always per-repo mutex first, then `index_lock` (never holding `index_lock` across clone/fetch).
    let repo_lock = server.chat_repos.repo_mutex(&forge_repo.repo);
    let _repo_guard = repo_lock.lock().await;

    let chat_repos_root = root_dir(&server.config.codex_home);
    if let Err(err) = auth::private_dir(&chat_repos_root) {
        return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err.to_string() }));
    }

    let snapshot = {
        let _io_guard = server.chat_repos.index_io_lock.lock().unwrap_or_else(|p| p.into_inner());
        load_index_to_change(&server.config.codex_home)
    };
    let snapshot = match snapshot {
        Ok(records) => records,
        Err(err) => {
            return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err.to_string() }));
        }
    };
    let existing_snapshot = if let Some(tid) = requested_thread {
        let Some(rec) = snapshot.iter().find(|r| r.thread == tid && r.repo == forge_repo.repo).cloned() else {
            return json_response(
                StatusCode::NOT_FOUND,
                json!({ "error": format!("No checkout `{tid}` for `{}`.", forge_repo.repo) }),
            );
        };
        Some(rec)
    } else {
        snapshot
            .iter()
            .find(|r| r.repo == forge_repo.repo && r.bridge == bridge && r.chat == chat)
            .cloned()
    };

    // A released checkout is made again by its reopen, which needs a place and the disk like a new one.
    if existing_snapshot.as_ref().is_none_or(|r| !has_worktree(r)) {
        if snapshot.iter().filter(|r| has_worktree(r)).count() >= settings.max_checkouts {
            return json_response(
                StatusCode::CONFLICT,
                json!({ "error": format!("Maximum checkouts ({}) reached on this node.", settings.max_checkouts) }),
            );
        }
        let probe = server.chat_repos.probe();
        let night_active = probe.swe_night_running();
        let floor = if night_active { DISK_FLOOR_NIGHT_BYTES } else { DISK_FLOOR_BYTES };
        let required = floor + DISK_HEADROOM_BYTES;
        match probe.free_bytes(&chat_repos_root) {
            Ok(free) if free < required => {
                return json_response(
                    StatusCode::INSUFFICIENT_STORAGE,
                    json!({
                        "error": format!(
                            "Free disk space is below the repository floor ({} GB required{}).",
                            required / GB,
                            if night_active { " while a SWE-bench night runs" } else { "" }
                        )
                    }),
                );
            }
            Err(err) => {
                return json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": format!("Could not check free disk space: {err}") }),
                );
            }
            Ok(_) => {}
        }
    }

    let base_git = chat_repos_root.join(&forge_repo.repo).join("base.git");
    if let Err(err) = sync_base_clone(&server, &base_git, &forge_repo).await {
        let status = if err == INITIAL_COMMIT_REQUIRED { StatusCode::CONFLICT } else { StatusCode::BAD_GATEWAY };
        return json_response(status, json!({ "error": err }));
    }

    // Submodules are set up only in a worktree this request made: on a re-open `submodule update`
    // would move the agent's submodule HEAD and `deinit -f` would clear a folder left empty.
    let mut fresh_worktree = true;
    let (created_new_worktree, candidate_thread, candidate_worktree_dir, candidate_branch) =
        if let Some(existing) = &existing_snapshot {
            // A checkout opened while the repository was read-only has no branch: it gets its
            // `phone/<thread>` once the repository is writable, or push, PR and merge refuse it.
            let branch = if forge_repo.read_only {
                None
            } else {
                existing.branch.clone().or_else(|| Some(format!("phone/{}", existing.thread)))
            };
            let wt_dir = PathBuf::from(&existing.dir);
            if let (true, None, Some(name)) = (wt_dir.join(".git").exists(), &existing.branch, &branch) {
                let on = run_git_checked(&server, Some(&wt_dir), &["symbolic-ref", "-q", "--short", "HEAD"], false).await;
                if !on.is_ok_and(|out| out.trim() == name.as_str())
                    && let Err(err) = run_git_checked(&server, Some(&wt_dir), &["checkout", "-b", name], false).await
                {
                    return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err }));
                }
            }
            fresh_worktree = !wt_dir.join(".git").exists();
            if fresh_worktree
                && let Err(err) = ensure_worktree(
                    &server,
                    &base_git,
                    &wt_dir,
                    &existing.thread,
                    &forge_repo,
                    branch.as_deref(),
                )
                .await
            {
                return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err }));
            }
            (false, existing.thread.clone(), wt_dir, branch)
        } else {
            let thread = unique_thread_id(&snapshot);
            let wt_dir = chat_repos_root
                .join(&forge_repo.repo)
                .join(format!("{bridge}-{thread}"));
            let branch = if forge_repo.read_only {
                None
            } else {
                Some(format!("phone/{thread}"))
            };
            if let Err(err) = ensure_worktree(&server, &base_git, &wt_dir, &thread, &forge_repo, branch.as_deref()).await
            {
                return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err }));
            }
            (true, thread, wt_dir, branch)
        };

    let candidate_dir_str = candidate_worktree_dir.to_string_lossy().into_owned();
    let new_branch = candidate_branch.clone();
    let now = now_secs();

    enum OpenIndexOutcome {
        Saved(CheckoutRecord),
        LostRace {
            winner: CheckoutRecord,
            remove_dir: PathBuf,
            remove_branch: Option<String>,
        },
        MaxCheckouts {
            remove_dir: PathBuf,
            remove_branch: Option<String>,
        },
        NotFound(String),
        ReadErr(String),
        SaveErr(String),
    }

    let outcome = 'index: {
        let _idx_guard = server.chat_repos.index_lock.lock().await;
        let _io_guard = server.chat_repos.index_io_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut records = match load_index_to_change(&server.config.codex_home) {
            Ok(records) => records,
            Err(e) => break 'index OpenIndexOutcome::ReadErr(e.to_string()),
        };
        let others = records.iter().filter(|r| r.dir != candidate_dir_str && has_worktree(r)).count();
        if fresh_worktree && !created_new_worktree && others >= settings.max_checkouts {
            // Its branch may hold the only copy of its commits: it stays.
            break 'index OpenIndexOutcome::MaxCheckouts { remove_dir: candidate_worktree_dir.clone(), remove_branch: None };
        }
        if let Some(tid) = requested_thread {
            if let Some(item) = records.iter_mut().find(|r| r.thread == tid && r.repo == forge_repo.repo) {
                item.last_used = now;
                item.read_only = forge_repo.read_only;
                item.base = forge_repo.default_branch.clone();
                if forge_repo.read_only {
                    item.branch = None;
                } else if item.branch.is_none() && item.dir == candidate_dir_str {
                    item.branch = candidate_branch.clone();
                }
                let rec = item.clone();
                match save_index(&server.config.codex_home, &records) {
                    Ok(()) => OpenIndexOutcome::Saved(rec),
                    Err(e) => OpenIndexOutcome::SaveErr(e.to_string()),
                }
            } else {
                OpenIndexOutcome::NotFound(format!("No checkout `{tid}` for `{}`.", forge_repo.repo))
            }
        } else if let Some(item) = records
            .iter_mut()
            .find(|r| r.repo == forge_repo.repo && r.bridge == bridge && r.chat == chat)
        {
            item.last_used = now;
            item.read_only = forge_repo.read_only;
            item.base = forge_repo.default_branch.clone();
            if forge_repo.read_only {
                item.branch = None;
            } else if item.branch.is_none() && item.dir == candidate_dir_str {
                item.branch = candidate_branch.clone();
            }
            let winner = item.clone();
            match save_index(&server.config.codex_home, &records) {
                Ok(()) => {
                    if created_new_worktree && winner.dir != candidate_dir_str {
                        OpenIndexOutcome::LostRace {
                            winner,
                            remove_dir: candidate_worktree_dir.clone(),
                            remove_branch: candidate_branch.clone(),
                        }
                    } else {
                        OpenIndexOutcome::Saved(winner)
                    }
                }
                Err(e) => OpenIndexOutcome::SaveErr(e.to_string()),
            }
        } else if others >= settings.max_checkouts {
            OpenIndexOutcome::MaxCheckouts {
                remove_dir: candidate_worktree_dir.clone(),
                remove_branch: candidate_branch.clone(),
            }
        } else {
            let rec = CheckoutRecord {
                thread: candidate_thread,
                repo: forge_repo.repo.clone(),
                bridge: bridge.to_string(),
                chat: chat.to_string(),
                device: caller_device,
                dir: candidate_dir_str,
                branch: candidate_branch,
                base: forge_repo.default_branch.clone(),
                app_threads: Vec::new(),
                read_only: forge_repo.read_only,
                created: now,
                last_used: now,
            };
            records.push(rec.clone());
            match save_index(&server.config.codex_home, &records) {
                Ok(()) => OpenIndexOutcome::Saved(rec),
                Err(e) => OpenIndexOutcome::SaveErr(e.to_string()),
            }
        }
    };

    let record = match outcome {
        OpenIndexOutcome::Saved(rec) => rec,
        OpenIndexOutcome::LostRace {
            winner,
            remove_dir,
            remove_branch,
        } => {
            cleanup_losing_worktree(&server, &base_git, &remove_dir, remove_branch.as_deref()).await;
            fresh_worktree = false;
            winner
        }
        OpenIndexOutcome::MaxCheckouts {
            remove_dir,
            remove_branch,
        } => {
            if fresh_worktree {
                cleanup_losing_worktree(&server, &base_git, &remove_dir, remove_branch.as_deref()).await;
            }
            return json_response(
                StatusCode::CONFLICT,
                json!({ "error": format!("Maximum checkouts ({}) reached on this node.", settings.max_checkouts) }),
            );
        }
        OpenIndexOutcome::NotFound(msg) => {
            return json_response(StatusCode::NOT_FOUND, json!({ "error": msg }));
        }
        // No record names the worktree this request made, and nothing is in it yet.
        OpenIndexOutcome::ReadErr(err) | OpenIndexOutcome::SaveErr(err) => {
            if created_new_worktree {
                cleanup_losing_worktree(&server, &base_git, &candidate_worktree_dir, new_branch.as_deref()).await;
            }
            return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err }));
        }
    };

    let worktree_path = PathBuf::from(&record.dir);
    let notes = if fresh_worktree {
        inspect_and_init_submodules_and_lfs(&server, &worktree_path, &base_url, &forge_repo).await
    } else {
        Vec::new()
    };

    let chat_key = record.chat_key();
    if let Err(e) =
        server
            .chat_repos
            .set_current_repo(&server.config.codex_home, &chat_key, &record.repo)
    {
        return json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": format!("could not save the chat's current repository: {e}") }),
        );
    }
    let switched_branch = record.branch.clone().unwrap_or_else(|| record.base.clone());
    server.chat_repos.record_event_for_record(
        &record,
        record.app_threads.last().map(String::as_str),
        None,
        RepoEventKind::Switched {
            branch: switched_branch,
        },
    );

    json_response(
        StatusCode::OK,
        json!({
            "thread": record.thread,
            "cwd": record.dir,
            "branch": record.branch,
            "read_only": record.read_only,
            "notes": notes,
        }),
    )
}

/// `POST /api/repos/off {bridge, chat}`: clears `current_repo` for `bridge:chat`, counts
/// uncommitted files (`git status --porcelain` lines) in the checkout, and records `RepoOff`.
async fn repo_off(State(server): State<Arc<Server>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(resp) = require_control_caller(&server, &headers) {
        return resp;
    }
    let Ok(request) = serde_json::from_slice::<Value>(&body) else {
        return json_response(StatusCode::BAD_REQUEST, json!({ "error": "send JSON {bridge, chat}" }));
    };
    let bridge = request.get("bridge").and_then(Value::as_str).unwrap_or("").trim();
    let chat = request.get("chat").and_then(Value::as_str).unwrap_or("").trim();
    if !KNOWN_BRIDGES.contains(&bridge) || chat.is_empty() || chat.len() > 200 {
        return json_response(StatusCode::BAD_REQUEST, json!({ "error": "valid bridge and chat are required" }));
    }
    let chat_key = chat_key_of(bridge, chat);
    let prev_repo = match server
        .chat_repos
        .clear_current_repo(&server.config.codex_home, &chat_key)
    {
        Ok(prev) => prev,
        Err(err) => {
            return json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": err.to_string() }),
            );
        }
    };
    let records = load_index(&server.config.codex_home);
    let matching_record = prev_repo
        .as_deref()
        .and_then(|repo| {
            records
                .iter()
                .filter(|r| r.bridge == bridge && r.chat == chat && r.repo == repo)
                .max_by_key(|r| r.last_used)
                .cloned()
        });

    if let Some(rec) = matching_record {
        // git status may take seconds on a large checkout: off the async workers.
        let counter = Arc::clone(&server);
        let dir = rec.dir.clone();
        let uncommitted = tokio::task::spawn_blocking(move || {
            count_porcelain_lines_sync(&counter, Path::new(&dir))
        })
        .await
        .unwrap_or(0);
        server.chat_repos.record_event_for_record(
            &rec,
            rec.app_threads.last().map(String::as_str),
            None,
            RepoEventKind::RepoOff { uncommitted },
        );
        json_response(
            StatusCode::OK,
            json!({
                "ok": true,
                "repo": rec.repo,
                "uncommitted": uncommitted,
            }),
        )
    } else if let Some(repo) = prev_repo {
        server.chat_repos.record_event(
            &chat_key,
            &repo,
            None,
            None,
            RepoEventKind::RepoOff { uncommitted: 0 },
        );
        json_response(
            StatusCode::OK,
            json!({
                "ok": true,
                "repo": repo,
                "uncommitted": 0,
            }),
        )
    } else {
        json_response(
            StatusCode::OK,
            json!({
                "ok": true,
                "repo": Value::Null,
                "uncommitted": 0,
            }),
        )
    }
}

/// `GET /api/repos/notices?after=<seq>`: drains repository notices for Telegram and Discord.
/// Auth: `server.bridge_session(&headers)` only.
async fn repo_notices(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if !server.bridge_session(&headers) {
        return json_response(
            StatusCode::FORBIDDEN,
            json!({ "error": "only ragon chat may drain repository notices" }),
        );
    }
    let after = query
        .get("after")
        .and_then(|s| crate::ascii_uint::<u64>(s))
        .unwrap_or(0);
    let (notices, seq) = server.chat_repos.notices_after(after);
    json_response(
        StatusCode::OK,
        json!({
            "notices": notices,
            "seq": seq,
        }),
    )
}

/// `GET /api/repos/current?bridge=&chat=&repo=`: returns `{repo, topic_repo_names, checkout}` for
/// the hub's typed-text check and its `/push` and `/merge`. `checkout` (`{thread, repo, branch,
/// base, notified}` or null) is the checkout of `repo` (or of the chat's current repository) this
/// chat opened last, else the one of any chat used last; `notified` says whether its notices reach
/// this chat. Auth: `server.bridge_session(&headers)` only.
async fn repo_current(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if !server.bridge_session(&headers) && !server.binding_caller(&headers) {
        return json_response(
            StatusCode::FORBIDDEN,
            json!({ "error": "only ragon chat may query the current repository" }),
        );
    }
    let bridge = query.get("bridge").map(String::as_str).unwrap_or("").trim();
    let chat = query.get("chat").map(String::as_str).unwrap_or("").trim();
    if !KNOWN_BRIDGES.contains(&bridge) || chat.is_empty() {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "bridge and chat query parameters are required" }),
        );
    }
    let chat_key = chat_key_of(bridge, chat);
    let current = server
        .chat_repos
        .current_repo(&server.config.codex_home, &chat_key);
    let records = load_index(&server.config.codex_home);
    let mut topic_repos: Vec<String> = Vec::new();
    if let Some(repo) = &current {
        topic_repos.push(repo.clone());
    }
    for rec in &records {
        if rec.bridge == bridge && rec.chat == chat && !topic_repos.contains(&rec.repo) {
            topic_repos.push(rec.repo.clone());
        }
    }
    let wanted = query
        .get("repo")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| current.clone());
    let checkout = wanted.as_deref().and_then(|repo| {
        records
            .iter()
            .filter(|r| r.repo == repo && r.bridge == bridge && r.chat == chat)
            .max_by_key(|r| r.last_used)
            .or_else(|| records.iter().filter(|r| r.repo == repo).max_by_key(|r| r.last_used))
    });
    let checkout = checkout.map(|rec| {
        json!({
            "thread": rec.thread,
            "repo": rec.repo,
            "branch": rec.branch,
            "base": rec.base,
            "notified": rec.bridge == bridge && rec.chat == chat,
        })
    });
    json_response(
        StatusCode::OK,
        json!({
            "repo": current,
            "topic_repo_names": topic_repos,
            "checkout": checkout,
        }),
    )
}

/// Whether the checkout `record` names has its folder, and so takes one of the `max_checkouts` places.
/// A folder that cannot be looked at counts.
fn has_worktree(record: &CheckoutRecord) -> bool {
    Path::new(&record.dir).try_exists().unwrap_or(true)
}

/// Frees up to `wanted` places by removing idle worktrees (§3.4), longest unused first. The records
/// stay, with their branches and threads, so opening the repository again makes the worktree again.
/// The caller holds no repository's mutex.
async fn release_idle_checkouts(server: &Server, settings: &ChatReposSettings, listing: &[ForgeRepo], mut records: Vec<CheckoutRecord>, wanted: usize) {
    let idle_before = server.chat_repos.now_secs().saturating_sub(settings.idle_days.saturating_mul(24 * 60 * 60));
    records.retain(|r| r.last_used <= idle_before && has_worktree(r));
    records.sort_by_key(|r| r.last_used);
    let mut freed = 0;
    for record in &records {
        if freed == wanted {
            return;
        }
        let Some(forge_repo) = listing.iter().find(|r| r.repo == record.repo) else { continue };
        let repo_lock = server.chat_repos.repo_mutex(&record.repo);
        // A repository in use right now is not idle.
        let Ok(_repo_guard) = repo_lock.try_lock() else { continue };
        if release_checkout(server, record, forge_repo, idle_before).await.is_some() {
            freed += 1;
        }
    }
}

/// Removes the worktree of `record` when it is certain that its threads have rested since
/// `idle_before`, that nothing in it is uncommitted or ignored by git and that the forge has its commits.
/// `None`: kept, also when any of these cannot be read. Caller holds the repository's mutex.
async fn release_checkout(server: &Server, record: &CheckoutRecord, forge_repo: &ForgeRepo, idle_before: u64) -> Option<()> {
    let codex_home = &server.config.codex_home;
    let dir = Path::new(&record.dir);
    if !is_repo_checkout(codex_home, dir) {
        return None;
    }
    checkout_threads_rest(server, record, idle_before).await?;
    if record.branch.is_some() && checkout_branch_mismatch(server, dir, record.branch.as_deref()).await.is_some() {
        return None;
    }
    let status = ["status", "--porcelain", "--untracked-files=all", "--ignored", "--ignore-submodules=none"];
    if !run_git_checked(server, Some(dir), &status, false).await.ok()?.trim().is_empty() {
        return None;
    }
    let base_git = root_dir(codex_home).join(&record.repo).join("base.git");
    sync_base_clone(server, &base_git, forge_repo).await.ok()?;
    let unpublished = ["rev-list", "--count", "HEAD", "--not", "--remotes=origin"];
    if run_git_checked(server, Some(dir), &unpublished, false).await.ok()?.trim() != "0" {
        return None;
    }
    // Asked again after the fetch, which may take minutes.
    checkout_threads_rest(server, record, idle_before).await?;
    let _idx_guard = server.chat_repos.index_lock.lock().await;
    if !load_index(codex_home).contains(record) {
        return None;
    }
    // Without `--force` git itself refuses a worktree that is no longer clean, but it deletes ignored
    // files without a word, so those are looked for again.
    if !run_git_checked(server, Some(dir), &status, false).await.ok()?.trim().is_empty() {
        return None;
    }
    run_git_checked(server, Some(&base_git), &["worktree", "remove", &record.dir], false).await.ok()?;
    server.chat_repos.revoke_full_access(&record.thread);
    Some(())
}

/// Asks the app-server whether every thread of the checkout, linked to it or only working in its
/// folder, is closed and was last used by `idle_before`. `None` when one is not or it does not say.
async fn checkout_threads_rest(server: &Server, record: &CheckoutRecord, idle_before: u64) -> Option<()> {
    let mut upstream = server.app_server.connect_once().await.ok()?;
    let mut next_id = initialize_own(&mut upstream, "ragon-web-reset").await?;
    let rests = |thread: &Value| {
        thread.pointer("/status/type").and_then(Value::as_str) == Some("notLoaded")
            && thread.get("updatedAt").and_then(Value::as_u64).is_some_and(|at| at <= idle_before)
    };
    for thread in &record.app_threads {
        let answer = reset_ask(&mut upstream, &mut next_id, "thread/read", json!({ "threadId": thread })).await?;
        answer.pointer("/result/thread").filter(|thread| rests(thread))?;
    }
    let mut folders = vec![record.dir.clone()];
    if let Ok(real) = Path::new(&record.dir).canonicalize() {
        folders.push(real.to_string_lossy().into_owned());
    }
    for archived in [false, true] {
        let params = json!({
            "cwd": folders,
            "archived": archived,
            "limit": 100,
            "modelProviders": [],
            "sourceKinds": [
                "cli", "vscode", "exec", "appServer", "subAgent", "subAgentReview", "subAgentCompact",
                "subAgentThreadSpawn", "subAgentOther", "unknown",
            ],
        });
        let answer = reset_ask(&mut upstream, &mut next_id, "thread/list", params).await?;
        let result = answer.get("result")?;
        // More than a page of threads: not all were seen.
        if !result.get("data")?.as_array()?.iter().all(rests) || result.get("nextCursor").is_some_and(|next| !next.is_null()) {
            return None;
        }
    }
    let _ = upstream.close(None).await;
    Some(())
}

/// Removes one worktree of `base.git`, or only git's entry for it when its folder is gone. Never `git
/// worktree prune`: that drops the git data of every checkout whose folder is elsewhere.
async fn remove_worktree(server: &Server, base_git: &Path, worktree_dir: &Path) {
    let dir_str = worktree_dir.to_string_lossy().into_owned();
    let _ = run_git(server, Some(base_git), &["worktree", "remove", "--force", &dir_str], false).await;
}

async fn cleanup_losing_worktree(server: &Server, base_git: &Path, worktree_dir: &Path, branch: Option<&str>) {
    remove_worktree(server, base_git, worktree_dir).await;
    let _ = std::fs::remove_dir_all(worktree_dir);
    // The entry of a worktree git refused to remove, one with a broken `.git` for one.
    remove_worktree(server, base_git, worktree_dir).await;
    if let Some(branch_name) = branch {
        let _ = run_git(server, Some(base_git), &["branch", "-D", branch_name], false).await;
    }
}

fn unique_thread_id(existing: &[CheckoutRecord]) -> String {
    for _ in 0..64 {
        let candidate = auth::random_hex(4);
        if !existing.iter().any(|r| r.thread == candidate) {
            return candidate;
        }
    }
    auth::random_hex(4)
}

/// Creates `<org>/<repo>/base.git` with `git clone --bare --no-recurse-submodules` on first open,
/// sets `remote.origin.url` to the forge's plain clone URL, and runs `git fetch` on every open.
async fn sync_base_clone(server: &Server, base_git: &Path, forge_repo: &ForgeRepo) -> Result<(), String> {
    if let Some(parent) = base_git.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let plain_url = strip_url_credentials(&forge_repo.clone_url);
    if !base_git.join("HEAD").exists() {
        let base_str = base_git.to_string_lossy().into_owned();
        run_git_checked(
            server,
            None,
            &["clone", "--bare", "--no-recurse-submodules", "--", &plain_url, &base_str],
            true,
        )
        .await?;
    }
    run_git_checked(server, Some(base_git), &["config", "remote.origin.url", &plain_url], false).await?;
    fetch_base_origin(server, base_git, &forge_repo.default_branch).await?;
    Ok(())
}

const INITIAL_COMMIT_REQUIRED: &str = "create an initial commit before opening this repository";

/// Fetches `origin`'s heads into `refs/remotes/origin/*` in `base.git` and detaches `base.git`'s
/// `HEAD` at `refs/remotes/origin/<default>`'s tip so no `phone/*` or `main` worktree branch is ever
/// overwritten or locked by `base.git`.
async fn fetch_base_origin(server: &Server, base_git: &Path, default_branch: &str) -> Result<(), String> {
    let _ = run_git_checked(
        server,
        Some(base_git),
        &["fetch", "--prune", "--update-head-ok", "origin", "+refs/heads/*:refs/remotes/origin/*"],
        true,
    )
    .await?;
    // `HEAD` is detached at the default branch's tip: git refuses a symbolic `HEAD` outside
    // `refs/heads/`, and a detached one locks no branch a worktree may want.
    let remote_default = format!("refs/remotes/origin/{default_branch}");
    let tip = match run_git_checked(server, Some(base_git), &["rev-parse", "--verify", &format!("{remote_default}^{{commit}}")], false).await {
        Ok(tip) => tip,
        Err(err) => {
            let heads = run_git_checked(server, Some(base_git), &["for-each-ref", "--count=1", "refs/remotes/origin/"], false).await?;
            return Err(if heads.trim().is_empty() { INITIAL_COMMIT_REQUIRED.to_string() } else { err });
        }
    };
    run_git_checked(server, Some(base_git), &["update-ref", "--no-deref", "HEAD", tip.trim()], false).await?;
    Ok(())
}

/// Adds or restores the linked worktree from `base.git`. Never deletes an existing folder whose
/// `.git` is missing; refuses with an explicit error so uncommitted files are never destroyed.
async fn ensure_worktree(
    server: &Server,
    base_git: &Path,
    worktree_dir: &Path,
    thread: &str,
    forge_repo: &ForgeRepo,
    branch: Option<&str>,
) -> Result<(), String> {
    if worktree_dir.exists() {
        return Err("the checkout folder exists but is not a worktree; remove it at the node".to_string());
    }
    // The parent first: git finds a missing folder by its real path, and follows a link on the way to it
    // only while the parent is there.
    if let Some(parent) = worktree_dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    // Its folder is gone: git refuses to add a worktree where it still has an entry for one.
    remove_worktree(server, base_git, worktree_dir).await;
    let dir_str = worktree_dir.to_string_lossy().into_owned();
    let tip = format!("refs/remotes/origin/{}", forge_repo.default_branch);
    if forge_repo.read_only || branch.is_none() {
        run_git_checked(
            server,
            Some(base_git),
            &["worktree", "add", "--detach", &dir_str, &tip],
            false,
        )
        .await?;
    } else {
        let branch_name = branch.map(str::to_string).unwrap_or_else(|| format!("phone/{thread}"));
        let branch_ref = format!("refs/heads/{branch_name}");
        let exists = run_git(server, Some(base_git), &["show-ref", "--verify", "--quiet", &branch_ref], false)
            .await
            .map(|o| o.status.success())
            .unwrap_or(false);
        if exists {
            run_git_checked(
                server,
                Some(base_git),
                &["worktree", "add", &dir_str, &branch_name],
                false,
            )
            .await?;
        } else {
            run_git_checked(
                server,
                Some(base_git),
                &["worktree", "add", "-b", &branch_name, &dir_str, &tip],
                false,
            )
            .await?;
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SubmoduleSpec {
    name: String,
    path: String,
    urls: Vec<String>,
}

/// Parses the NUL-terminated output of `git config -f .gitmodules -z --get-regexp '^submodule\..*\.(url|path)$'`.
fn parse_gitmodules_config_z(output: &str) -> Vec<SubmoduleSpec> {
    let mut specs: Vec<(String, Option<String>, Vec<String>)> = Vec::new();
    for entry in output.split('\0') {
        if entry.is_empty() {
            continue;
        }
        let Some((raw_key, raw_val)) = entry.split_once('\n') else {
            continue;
        };
        let key = raw_key.trim();
        let val = raw_val.trim().to_string();
        let Some(rest) = key.strip_prefix("submodule.") else {
            continue;
        };
        let (name, is_path) = if let Some(n) = rest.strip_suffix(".path") {
            (n, true)
        } else if let Some(n) = rest.strip_suffix(".url") {
            (n, false)
        } else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let slot = if let Some(existing) = specs.iter_mut().find(|(n, _, _)| n == name) {
            existing
        } else {
            specs.push((name.to_string(), None, Vec::new()));
            specs.last_mut().unwrap()
        };
        if is_path {
            slot.1 = Some(val);
        } else {
            slot.2.push(val);
        }
    }
    specs
        .into_iter()
        .filter(|(_, _, urls)| !urls.is_empty())
        .map(|(name, path, urls)| SubmoduleSpec {
            path: path.unwrap_or_else(|| name.clone()),
            name,
            urls,
        })
        .collect()
}

fn rewrite_forge_submodule_url(sub_url: &str, base_url: &str, parent_repo: &ForgeRepo) -> Option<String> {
    let base = base_url.trim_end_matches('/');
    let trimmed = sub_url.trim();
    if trimmed.starts_with(base) {
        let suffix = trimmed.strip_prefix(base).unwrap_or("");
        if suffix.is_empty() || suffix.starts_with('/') {
            return Some(strip_url_credentials(trimmed));
        }
    }
    if trimmed.starts_with("./") || trimmed.starts_with("../") {
        let parent_clone = strip_url_credentials(&parent_repo.clone_url);
        if let Some((parent_dir, _)) = parent_clone.trim_end_matches('/').rsplit_once('/') {
            let mut parts: Vec<&str> = parent_dir.split('/').collect();
            for seg in trimmed.split('/') {
                match seg {
                    "." | "" => {}
                    ".." => {
                        if parts.len() > 3 {
                            parts.pop();
                        }
                    }
                    other => parts.push(other),
                }
            }
            return Some(parts.join("/"));
        }
    }
    None
}

async fn inspect_and_init_submodules_and_lfs(
    server: &Server,
    worktree_dir: &Path,
    base_url: &str,
    parent_repo: &ForgeRepo,
) -> Vec<String> {
    let mut notes = Vec::new();
    let gitmodules_path = worktree_dir.join(".gitmodules");
    if gitmodules_path.is_file() {
        let gm_out = run_git(
            server,
            Some(worktree_dir),
            &[
                "-c",
                "protocol.allow=never",
                "-c",
                "protocol.http.allow=always",
                "config",
                "-f",
                ".gitmodules",
                "-z",
                "--get-regexp",
                "^submodule\\..*\\.(url|path)$",
            ],
            true,
        )
        .await;
        if let Ok(out) = gm_out {
            let text = String::from_utf8_lossy(&out.stdout);
            for sub in parse_gitmodules_config_z(&text) {
                if !valid_worktree_rel_path(&sub.path) {
                    notes.push(format!("submodule {} has an invalid path and was skipped", sub.path));
                    continue;
                }
                let config_key = format!("submodule.{}.url", sub.name);
                let _ = run_git(
                    server,
                    Some(worktree_dir),
                    &[
                        "-c",
                        "protocol.allow=never",
                        "-c",
                        "protocol.http.allow=always",
                        "submodule",
                        "init",
                        "--",
                        &sub.path,
                    ],
                    true,
                )
                .await;

                let effective_url = run_git(
                    server,
                    Some(worktree_dir),
                    &[
                        "-c",
                        "protocol.allow=never",
                        "-c",
                        "protocol.http.allow=always",
                        "config",
                        "--get",
                        &config_key,
                    ],
                    true,
                )
                .await
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| sub.urls.last().cloned().unwrap_or_default());

                let all_urls_on_forge = sub
                    .urls
                    .iter()
                    .all(|u| rewrite_forge_submodule_url(u, base_url, parent_repo).is_some());
                let rewritten_effective =
                    rewrite_forge_submodule_url(&effective_url, base_url, parent_repo).filter(|_| all_urls_on_forge);

                if let Some(rewritten_url) = rewritten_effective {
                    let _ = run_git_checked(
                        server,
                        Some(worktree_dir),
                        &[
                            "-c",
                            "protocol.allow=never",
                            "-c",
                            "protocol.http.allow=always",
                            "config",
                            &config_key,
                            &rewritten_url,
                        ],
                        true,
                    )
                    .await;
                    if let Err(err) = run_git_checked(
                        server,
                        Some(worktree_dir),
                        &[
                            "-c",
                            "protocol.allow=never",
                            "-c",
                            "protocol.http.allow=always",
                            "submodule",
                            "update",
                            "--no-fetch",
                            "--",
                            &sub.path,
                        ],
                        true,
                    )
                    .await
                    {
                        if let Err(err2) = run_git_checked(
                            server,
                            Some(worktree_dir),
                            &[
                                "-c",
                                "protocol.allow=never",
                                "-c",
                                "protocol.http.allow=always",
                                "submodule",
                                "update",
                                "--",
                                &sub.path,
                            ],
                            true,
                        )
                        .await
                        {
                            notes.push(format!("submodule {} could not be updated: {err}; {err2}", sub.path));
                        }
                    }
                } else {
                    let _ = run_git(
                        server,
                        Some(worktree_dir),
                        &[
                            "-c",
                            "protocol.allow=never",
                            "-c",
                            "protocol.http.allow=always",
                            "submodule",
                            "deinit",
                            "-f",
                            "--",
                            &sub.path,
                        ],
                        true,
                    )
                    .await;
                    let _ = run_git(
                        server,
                        Some(worktree_dir),
                        &[
                            "-c",
                            "protocol.allow=never",
                            "-c",
                            "protocol.http.allow=always",
                            "config",
                            "--unset-all",
                            &config_key,
                        ],
                        true,
                    )
                    .await;
                    notes.push(format!("submodule {} points outside the forge and was left empty", sub.path));
                }
            }
        }
    }

    let gitattributes_path = worktree_dir.join(".gitattributes");
    if let Ok(attrs) = std::fs::read_to_string(&gitattributes_path)
        && attrs.contains("filter=lfs")
    {
        notes.push("Git LFS objects are not fetched on open (.gitattributes mentions filter=lfs).".to_string());
    }
    notes
}

fn find_checked_out_thread(server: &Server, thread: &str) -> Result<(CheckoutRecord, PathBuf), Response> {
    if !valid_thread_id(thread) {
        return Err(json_response(StatusCode::NOT_FOUND, json!({ "error": "no such checkout thread" })));
    }
    let root = root_dir(&server.config.codex_home);
    let records = load_index(&server.config.codex_home);
    let Some(record) = records.into_iter().find(|r| r.thread == thread) else {
        return Err(json_response(StatusCode::NOT_FOUND, json!({ "error": "no such checkout thread" })));
    };
    let dir = PathBuf::from(&record.dir);
    if !dir.starts_with(&root) || !dir.exists() {
        return Err(json_response(StatusCode::NOT_FOUND, json!({ "error": "checkout directory is missing" })));
    }
    Ok((record, dir))
}

/// Reports why a writable checkout is no longer on the branch recorded for it.
async fn checkout_branch_mismatch(server: &Server, dir: &Path, tracked: Option<&str>) -> Option<String> {
    let Some(tracked) = tracked else {
        return Some("This checkout has no recorded branch. Reopen it before using Commit.".to_string());
    };
    match run_git(server, Some(dir), &["symbolic-ref", "--quiet", "HEAD"], false).await {
        Ok(out) if out.status.success() => {
            let head = String::from_utf8_lossy(&out.stdout);
            let current = head.trim_end().strip_prefix("refs/heads/").unwrap_or(head.trim_end());
            (current != tracked).then(|| {
                format!("This checkout is on {current}. Preserve your work and switch back to {tracked} before using Commit.")
            })
        }
        Ok(out) if out.status.code() == Some(1) => Some(format!(
            "This checkout has a detached HEAD. Save your detached work on a branch and switch back to {tracked} before using Commit."
        )),
        _ => Some("Could not verify the checkout branch. Check Git status before using Commit.".to_string()),
    }
}

/// `GET /api/repos/state?thread=&intent=`: branch, ahead/behind against `base.git`'s default branch
/// tip, uncommitted file stat list, `read_only`, `private`, `budget`, `warnings`, `allow_main`,
/// `merge_in_progress`, and (when `intent` is given) a single-use 32-hex confirmation nonce `confirm`.
async fn repo_state(
    State(server): State<Arc<Server>>,
    caller: Option<axum::Extension<crate::server::AdmittedCaller>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let (_caller_device, caller_nonce_id) = match require_control_caller_with_session(&server, &headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let (settings, base_url, token) = match ensure_service_ready(&server).await {
        Ok(ready) => ready,
        Err(resp) => return resp,
    };
    let thread = query.get("thread").map(String::as_str).unwrap_or("");
    let (record, worktree_dir) = match find_checked_out_thread(&server, thread) {
        Ok(found) => found,
        Err(resp) => return resp,
    };

    let intent_opt = query.get("intent").map(|s| s.trim()).filter(|s| !s.is_empty());
    if let Some(intent) = intent_opt
        && !VALID_INTENTS.contains(&intent)
    {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "intent must be commit, push, update, merge, pr, main, budget, or access" }),
        );
    }
    if intent_opt == Some("access") && crate::server::AdmittedCaller::is_bridge(caller) {
        return full_access_bridge_refusal();
    }

    let forge_repo = get_or_fetch_listing(&server, &base_url, &token)
        .await
        .ok()
        .and_then(|list| list.into_iter().find(|r| r.repo == record.repo));
    let private = forge_repo.as_ref().is_some_and(|repo| repo.private);

    let (ahead, behind) = ahead_behind(&server, &worktree_dir, &record.base).await;
    let uncommitted = match uncommitted_stats(&server, &worktree_dir).await {
        Ok(stats) => stats,
        Err(err) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
    };

    let (used, limit, resets_at) = server.chat_repos.budget_snapshot(&record, settings.tokens_per_day);
    let warnings = server.chat_repos
        .warnings_for(&server, &record, forge_repo.as_ref())
        .await;
    let allow_main = settings.allow_main.iter().any(|r| r == &record.repo);
    let full_access = server.chat_repos.effective_full_access(&settings, &record);
    let merge_in_progress = run_git(&server, Some(&worktree_dir), &["rev-parse", "-q", "--verify", "MERGE_HEAD"], false)
        .await
        .is_ok_and(|output| output.status.success());

    let mut payload = json!({
        "repo": record.repo,
        "branch": record.branch,
        "base": record.base,
        "ahead": ahead,
        "behind": behind,
        "uncommitted": uncommitted,
        "read_only": record.read_only,
        "private": private,
        "budget": {
            "used": used,
            "limit": limit,
            "resets_at": resets_at,
        },
        "warnings": warnings,
        "allow_main": allow_main,
        "full_access_allowed": settings.full_access,
        "full_access": full_access,
        "merge_in_progress": merge_in_progress,
    });
    if !record.read_only
        && let Some(warning) = checkout_branch_mismatch(&server, &worktree_dir, record.branch.as_deref()).await
    {
        payload["branch_mismatch"] = json!(warning);
    }
    let head = worktree_head(&server, &worktree_dir).await.ok();
    if let (Some(branch), Some(head)) = (record.branch.as_deref(), head.as_deref()) {
        payload["head"] = json!(head);
        if let Ok(unpushed) = unpushed_count(&server, &worktree_dir, &record.base, branch, head).await {
            payload["unpushed"] = json!(unpushed);
        }
    }
    if let Some(intent) = intent_opt {
        // A confirmation to push or merge names the commit and branches it was shown for; with
        // no branch (read-only) or no readable `HEAD` it names none and the route refuses it.
        let target = if BOUND_INTENTS.contains(&intent) {
            record.branch.as_ref().zip(head).map(|(branch, head)| NonceTarget {
                head,
                branch: branch.clone(),
                base: record.base.clone(),
            })
        } else {
            None
        };
        let nonce = server.chat_repos.issue_nonce_for(&caller_nonce_id, &record.thread, intent, target);
        payload["confirm"] = json!(nonce);
    }

    json_response(StatusCode::OK, payload)
}

async fn ahead_behind(server: &Server, worktree_dir: &Path, base_branch: &str) -> (u64, u64) {
    let range = format!("refs/remotes/origin/{base_branch}...HEAD");
    let Ok(out) = run_git_checked(server, Some(worktree_dir), &["rev-list", "--left-right", "--count", &range], false).await else {
        return (0, 0);
    };
    let mut parts = out.split_whitespace();
    let behind = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    let ahead = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    (ahead, behind)
}

async fn uncommitted_stats(server: &Server, worktree_dir: &Path) -> Result<Vec<Value>, String> {
    let numstat = run_git_checked(
        server,
        Some(worktree_dir),
        &["diff", "--numstat", "-z", "--no-renames", "HEAD", "--"],
        false,
    )
    .await?;
    let mut entries = parse_numstat(&numstat);
    let mut seen: std::collections::HashSet<String> = entries
        .iter()
        .filter_map(|v| v.get("path").and_then(Value::as_str).map(str::to_string))
        .collect();

    let untracked = run_git_checked(
        server,
        Some(worktree_dir),
        &["ls-files", "--others", "--exclude-standard"],
        false,
    )
    .await?;
    let mut untracked_rels = Vec::new();
    for line in untracked.lines() {
        let rel = line.trim();
        if rel.is_empty() || seen.contains(rel) || !valid_worktree_rel_path(rel) {
            continue;
        }
        seen.insert(rel.to_string());
        untracked_rels.push(rel.to_string());
    }
    if !untracked_rels.is_empty() {
        let wt = worktree_dir.to_path_buf();
        let counted = tokio::task::spawn_blocking(move || {
            untracked_rels
                .into_iter()
                .map(|rel| {
                    let added = count_file_lines(&wt.join(&rel));
                    json!({
                        "path": rel,
                        "added": added,
                        "removed": 0u64,
                    })
                })
                .collect::<Vec<Value>>()
        })
        .await
        .map_err(|e| format!("failed to count untracked file lines: {e}"))?;
        entries.extend(counted);
    }
    Ok(entries)
}

/// Parses `git diff --numstat -z --no-renames`: one `added\tremoved\tpath` record per NUL, the
/// path as it is on disk (not quoted, never `old => new`).
fn parse_numstat(output: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for record in output.split('\0') {
        let mut parts = record.trim_start_matches('\n').splitn(3, '\t');
        let (Some(add_str), Some(rem_str), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let added = add_str.trim().parse::<u64>().unwrap_or(0);
        let removed = rem_str.trim().parse::<u64>().unwrap_or(0);
        let clean_path = path;
        if !clean_path.is_empty() {
            out.push(json!({
                "path": clean_path,
                "added": added,
                "removed": removed,
            }));
        }
    }
    out
}

/// Counts lines of a regular file (never following symlinks) of at most `MAX_UNTRACKED_STAT_BYTES`
/// (8 MiB) in a streaming 8 KiB buffer. Returns `None` for symlinks, special files, or files > 8 MiB.
fn count_file_lines(path: &Path) -> Option<u64> {
    use std::io::Read;

    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.len() > MAX_UNTRACKED_STAT_BYTES {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = [0u8; 8192];
    let mut total_bytes = 0u64;
    let mut newlines = 0u64;
    let mut last_byte = None;
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        total_bytes = total_bytes.saturating_add(n as u64);
        if total_bytes > MAX_UNTRACKED_STAT_BYTES {
            return None;
        }
        newlines += buf[..n].iter().filter(|&&b| b == b'\n').count() as u64;
        last_byte = Some(buf[n - 1]);
    }
    match last_byte {
        None => Some(0),
        Some(b'\n') => Some(newlines),
        Some(_) => Some(newlines + 1),
    }
}

async fn merge_base(server: &Server, worktree_dir: &Path, base_branch: &str) -> Result<String, String> {
    let base_ref = format!("refs/remotes/origin/{base_branch}");
    let out = run_git_checked(server, Some(worktree_dir), &["merge-base", &base_ref, "HEAD"], false).await?;
    Ok(out.trim().to_string())
}

/// `GET /api/repos/diff?thread=&scope=uncommitted|branch&path=`: without `path`, a stat list
/// `[{path, added, removed}]`; with `path`, that file's unified diff text (`{path, diff}`).
async fn repo_diff(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = require_control_caller(&server, &headers) {
        return resp;
    }
    if let Err(resp) = ensure_service_ready(&server).await {
        return resp;
    }
    let thread = query.get("thread").map(String::as_str).unwrap_or("");
    let scope = query.get("scope").map(String::as_str).unwrap_or("uncommitted");
    if scope == "turn" {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "the turn scope comes from the app-server" }),
        );
    }
    if scope != "uncommitted" && scope != "branch" {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "scope must be uncommitted, branch, or turn" }),
        );
    }
    let (record, worktree_dir) = match find_checked_out_thread(&server, thread) {
        Ok(found) => found,
        Err(resp) => return resp,
    };

    let file_path = query.get("path").map(String::as_str).filter(|s| !s.is_empty());
    if let Some(rel) = file_path {
        if !valid_worktree_rel_path(rel) {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": "path must be a relative path inside the worktree" }),
            );
        }
        let candidate = worktree_dir.join(rel);
        if let Ok(canon_wt) = worktree_dir.canonicalize()
            && let Ok(canon_file) = candidate.canonicalize()
            && !canon_file.starts_with(&canon_wt)
        {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": "path escapes the worktree" }),
            );
        }

        let diff_text = if scope == "uncommitted" {
            match uncommitted_file_diff(&server, &worktree_dir, rel).await {
                Ok(text) => text,
                Err(err) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
            }
        } else {
            let mb = match merge_base(&server, &worktree_dir, &record.base).await {
                Ok(mb) => mb,
                Err(err) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
            };
            let range = format!("{mb}..HEAD");
            match run_git_diff_capped(
                &server,
                &worktree_dir,
                &["diff", &range, "--", &literal_pathspec(rel)],
                true,
            )
            .await
            {
                Ok(text) => text,
                Err(err) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
            }
        };
        return json_response(StatusCode::OK, json!({ "path": rel, "diff": diff_text }));
    }

    if scope == "uncommitted" {
        match uncommitted_stats(&server, &worktree_dir).await {
            Ok(stats) => json_response(StatusCode::OK, Value::Array(stats)),
            Err(err) => json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
        }
    } else {
        let mb = match merge_base(&server, &worktree_dir, &record.base).await {
            Ok(mb) => mb,
            Err(err) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
        };
        let range = format!("{mb}..HEAD");
        match run_git_checked(
            &server,
            Some(&worktree_dir),
            &["diff", "--numstat", "-z", "--no-renames", &range, "--"],
            false,
        )
        .await
        {
            Ok(out) => json_response(StatusCode::OK, Value::Array(parse_numstat(&out))),
            Err(err) => json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
        }
    }
}

/// `rel` as a pathspec that names that one path: no glob, no `:(magic)`.
fn literal_pathspec(rel: &str) -> String {
    format!(":(literal){rel}")
}

async fn uncommitted_file_diff(
    server: &Server,
    worktree_dir: &Path,
    rel: &str,
) -> Result<String, String> {
    let tracked_diff = run_git_diff_capped(
        server,
        worktree_dir,
        &["diff", "HEAD", "--", &literal_pathspec(rel)],
        true,
    )
    .await?;
    if !tracked_diff.is_empty() {
        return Ok(tracked_diff);
    }
    let untracked = run_git_checked(
        server,
        Some(worktree_dir),
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "--",
            &literal_pathspec(rel),
        ],
        false,
    )
    .await?;
    if !untracked.trim().is_empty() {
        let full = worktree_dir.join(rel);
        let Ok(meta) = std::fs::symlink_metadata(&full) else {
            return Ok(String::new());
        };
        if !meta.file_type().is_file() || meta.len() > MAX_UNTRACKED_STAT_BYTES {
            return Ok("(cut: open the file to see all)".to_string());
        }
        return run_git_diff_capped(server, worktree_dir, &["diff", "--no-index", "--", "/dev/null", rel], false).await;
    }
    Ok(String::new())
}

/// `GET /api/repos/log?thread=`: the branch's commits since the merge-base with the default branch.
async fn repo_log(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = require_control_caller(&server, &headers) {
        return resp;
    }
    if let Err(resp) = ensure_service_ready(&server).await {
        return resp;
    }
    let thread = query.get("thread").map(String::as_str).unwrap_or("");
    let (record, worktree_dir) = match find_checked_out_thread(&server, thread) {
        Ok(found) => found,
        Err(resp) => return resp,
    };
    let mb = match merge_base(&server, &worktree_dir, &record.base).await {
        Ok(mb) => mb,
        Err(err) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
    };
    let range = format!("{mb}..HEAD");
    let out = match run_git_checked(
        &server,
        Some(&worktree_dir),
        &["log", "--format=%H%x1f%s%x1f%an%x1f%ct", &range],
        false,
    )
    .await
    {
        Ok(out) => out,
        Err(err) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
    };

    let mut commits = Vec::new();
    for line in out.lines() {
        let mut fields = line.splitn(4, '\x1f');
        let (Some(id), Some(subject), Some(author), Some(time_str)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let time = time_str.trim().parse::<u64>().unwrap_or(0);
        commits.push(json!({
            "id": id,
            "subject": subject,
            "author": author,
            "time": time,
        }));
    }
    json_response(StatusCode::OK, Value::Array(commits))
}

/// Derives the user's home directory as three levels above `server.config.user_config`
/// (`<home>/.config/dreamference/config.toml`), matching `server.rs`'s `night_candidates`.
fn user_home_dir(server: &Server) -> Option<PathBuf> {
    let cfg = server.config.user_config.as_deref()?;
    Some(cfg.parent()?.parent()?.parent()?.to_path_buf())
}

/// Reads `user.name` and `user.email` from the user's `.gitconfig` (or `.config/git/config`)
/// without exposing the user's global git configuration to forge commands.
async fn read_owner_git_identity(server: &Server) -> Result<(String, String), String> {
    let mut candidates = Vec::new();
    if let Some(home) = user_home_dir(server) {
        candidates.push(home.join(".gitconfig"));
        candidates.push(home.join(".config/git/config"));
    }
    if !candidates.iter().any(|p| p.exists()) {
        candidates.push(server.config.codex_home.join(".gitconfig"));
        candidates.push(server.config.codex_home.join(".config/git/config"));
    }

    let mut name: Option<String> = None;
    let mut email: Option<String> = None;
    for file in candidates {
        if !file.exists() {
            continue;
        }
        let file_str = file.to_string_lossy().into_owned();
        if name.is_none()
            && let Ok(out) = run_git(
                server,
                None,
                &[
                    "config",
                    "--includes",
                    "--file",
                    &file_str,
                    "--get",
                    "user.name",
                ],
                false,
            )
            .await
            && out.status.success()
        {
            let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !val.is_empty() {
                name = Some(val);
            }
        }
        if email.is_none()
            && let Ok(out) = run_git(
                server,
                None,
                &[
                    "config",
                    "--includes",
                    "--file",
                    &file_str,
                    "--get",
                    "user.email",
                ],
                false,
            )
            .await
            && out.status.success()
        {
            let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !val.is_empty() {
                email = Some(val);
            }
        }
    }

    let Some(user_name) = name else {
        return Err("git user.name is not set in ~/.gitconfig".to_string());
    };
    let Some(user_email) = email else {
        return Err("git user.email is not set in ~/.gitconfig".to_string());
    };
    Ok((user_name, user_email))
}

struct MutationRequest {
    caller_nonce_id: String,
    confirm: String,
    settings: ChatReposSettings,
    base_url: String,
    token: String,
    request: Value,
    record: CheckoutRecord,
    worktree_dir: PathBuf,
}

impl ChatRepos {
    /// Checks whether `nonce` is a valid unexpired confirmation nonce for `(caller, thread, intent)`
    /// without consuming it yet.
    pub fn check_nonce(&self, caller: &str, thread: &str, intent: &str, nonce: &str) -> bool {
        if nonce.len() != 32 || !nonce.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return false;
        }
        let mut nonces = self.nonces.lock().unwrap_or_else(|p| p.into_inner());
        nonces.retain(|_, v| v.issued_at.elapsed() < CONFIRM_TTL);
        nonces
            .get(nonce)
            .is_some_and(|entry| entry.caller == caller && entry.thread == thread && entry.intent == intent)
    }
}

/// Common pre-flight for every mutating `/api/repos/*` POST route: checks caller control scope,
/// forge readiness, JSON body, checked-out `thread`, and verifies that a valid `confirm` nonce is
/// present without consuming it until body and writability validation succeed.
async fn prepare_mutation_request(
    server: &Server,
    headers: &HeaderMap,
    body: &Bytes,
    intent: &str,
) -> Result<MutationRequest, Response> {
    let (_caller_device, caller_nonce_id) = require_control_caller_with_session(server, headers)?;
    let (settings, base_url, token) = ensure_service_ready(server).await?;
    let request: Value = serde_json::from_slice(body)
        .map_err(|_| json_response(StatusCode::BAD_REQUEST, json!({ "error": "send JSON" })))?;
    let thread = request.get("thread").and_then(Value::as_str).unwrap_or("").trim();
    let confirm = request
        .get("confirm")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let (record, worktree_dir) = find_checked_out_thread(server, thread)?;
    if !server
        .chat_repos
        .check_nonce(&caller_nonce_id, &record.thread, intent, &confirm)
    {
        return Err(confirmation_expired_response());
    }
    Ok(MutationRequest {
        caller_nonce_id,
        confirm,
        settings,
        base_url,
        token,
        request,
        record,
        worktree_dir,
    })
}

fn consume_mutation_nonce(server: &Server, req: &MutationRequest, intent: &str) -> Result<(), Response> {
    if !server
        .chat_repos
        .consume_nonce(&req.caller_nonce_id, &req.record.thread, intent, &req.confirm)
    {
        return Err(confirmation_expired_response());
    }
    Ok(())
}

/// The intents whose confirmation names a commit, a branch and a base (`NonceTarget`).
const BOUND_INTENTS: &[&str] = &["push", "pr", "merge"];

fn confirmation_expired_response() -> Response {
    json_response(
        StatusCode::CONFLICT,
        json!({ "error": "confirmation missing or expired", "code": "expired" }),
    )
}

fn confirmation_moved_response() -> Response {
    json_response(
        StatusCode::CONFLICT,
        json!({ "error": "the branch moved since you confirmed; confirm again", "code": "moved" }),
    )
}

/// Reads the full commit id `HEAD` names in `worktree_dir`.
async fn worktree_head(server: &Server, worktree_dir: &Path) -> Result<String, String> {
    let out = run_git_checked(server, Some(worktree_dir), &["rev-parse", "--verify", "HEAD^{commit}"], false).await?;
    let head = out.trim().to_string();
    if head.len() < 40 || !head.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("git rev-parse gave no commit id".to_string());
    }
    Ok(head)
}

/// Consumes the confirmation of a `push`, `pr` or `merge` and checks that the checkout is still
/// what was confirmed: the same branch and base in `index.json`, the same worktree and the same
/// commit at `HEAD`. The caller holds the repository's lock, so no other route moves the branch
/// in between; a commit the agent makes afterwards is not pushed, because the routes push and
/// merge the returned `head`, never `HEAD`. A nonce issued without a target is refused.
async fn consume_bound_nonce(server: &Server, req: &MutationRequest, intent: &str) -> Result<NonceTarget, Response> {
    let Some(target) = server
        .chat_repos
        .take_nonce(&req.caller_nonce_id, &req.record.thread, intent, &req.confirm)
    else {
        return Err(confirmation_expired_response());
    };
    let Some(target) = target else {
        return Err(confirmation_moved_response());
    };
    let (record, worktree_dir) = find_checked_out_thread(server, &req.record.thread)?;
    if record.branch.as_deref() != Some(target.branch.as_str())
        || req.record.branch.as_deref() != Some(target.branch.as_str())
        || record.base != target.base
        || req.record.base != target.base
        || worktree_dir != req.worktree_dir
    {
        return Err(confirmation_moved_response());
    }
    match worktree_head(server, &worktree_dir).await {
        Ok(head) if head == target.head => Ok(target),
        Ok(_) => Err(confirmation_moved_response()),
        Err(err) => Err(json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err }))),
    }
}

fn record_refused(server: &Server, record: &CheckoutRecord, action: RefusedAction) {
    server.chat_repos.record_event_for_record(
        record,
        record.app_threads.last().map(String::as_str),
        None,
        RepoEventKind::Refused { action },
    );
}

fn read_only_response() -> Response {
    json_response(
        StatusCode::FORBIDDEN,
        json!({ "error": "this repository is read-only on the forge" }),
    )
}

fn read_only_response_for(server: &Server, record: &CheckoutRecord, action: RefusedAction) -> Response {
    record_refused(server, record, action);
    read_only_response()
}

/// Whether an unmerged path is still as the merge left it, so `/commit` must not stage it. The
/// agent cannot stage (its sandbox holds `.git` read-only), so a resolution is a deleted file or
/// an edited one without conflict markers. Where git writes no markers (binary, a `merge`
/// attribute, one side removed the file) the file must differ from the side git left there.
/// Anything that cannot be judged (a link, a submodule, a very large file) stays unresolved.
async fn holds_unresolved_conflict(server: &Server, dir: &Path) -> Result<bool, String> {
    const MAX_READ: u64 = 16 * 1024 * 1024;
    let listed = run_git_checked(server, Some(dir), &["ls-files", "--unmerged", "-z"], false).await?;
    // Path to its (mode, object) in the base, our and their stage.
    let mut paths: std::collections::BTreeMap<&str, [Option<(&str, &str)>; 3]> = Default::default();
    for entry in listed.split_terminator('\0') {
        let Some((info, path)) = entry.split_once('\t') else { return Ok(true) };
        let mut info = info.split(' ');
        let (Some(mode), Some(object), Some(stage @ 1..=3)) =
            (info.next(), info.next(), info.next().and_then(|n| n.parse::<usize>().ok()))
        else {
            return Ok(true);
        };
        paths.entry(path).or_default()[stage - 1] = Some((mode, object));
    }
    for (path, stages) in paths {
        // A name that is not UTF-8 reads here as some other name, which is not there.
        if path.contains('\u{FFFD}') || stages.iter().flatten().any(|(mode, _)| !mode.starts_with("100")) {
            return Ok(true);
        }
        let file = dir.join(path);
        match tokio::fs::symlink_metadata(&file).await {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Ok(meta) if meta.is_file() && meta.len() <= MAX_READ => {}
            _ => return Ok(true),
        }
        let Ok(content) = tokio::fs::read(&file).await else { return Ok(true) };
        if content
            .split(|byte| *byte == b'\n')
            .any(|line| line.starts_with(b"<<<<<<<") || line.starts_with(b">>>>>>>"))
        {
            return Ok(true);
        }
        let [base, ours, theirs] = stages;
        let Some(left) = ours.or(theirs) else { continue };
        let attributes = run_git_checked(
            server,
            Some(dir),
            &["check-attr", "-z", "merge", "conflict-marker-size", "--", path],
            false,
        )
        .await?;
        let mut values = attributes.split_terminator('\0').skip(2).step_by(3);
        let merge = values.next();
        if values.next() != Some("unspecified") {
            return Ok(true);
        }
        let mut marked = matches!(merge, Some("unspecified" | "set" | "text"))
            && matches!((ours, theirs), (Some(a), Some(b)) if a.0 == b.0 && a.1 != b.1);
        for (_, object) in [base, ours, theirs].into_iter().flatten() {
            if !marked {
                break;
            }
            let blob = run_git(server, Some(dir), &["cat-file", "blob", object], false).await?;
            marked = blob.status.success() && !blob.stdout.iter().take(8000).any(|byte| *byte == 0);
        }
        // Hashed by git, so that line-ending and other filters count as `git add` would.
        if !marked
            && run_git_checked(server, Some(dir), &["hash-object", "--", path], false).await?.trim() == left.1
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `POST /api/repos/commit {thread, message, confirm}` (§4.4): stages all changes and commits with
/// the node owner's git identity, never adding a trailer or messenger name.
async fn repo_commit(State(server): State<Arc<Server>>, headers: HeaderMap, body: Bytes) -> Response {
    let mreq = match prepare_mutation_request(&server, &headers, &body, "commit").await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if mreq.record.read_only {
        return read_only_response_for(&server, &mreq.record, RefusedAction::Commit);
    }
    let message = mreq.request.get("message").and_then(Value::as_str).unwrap_or("").trim();
    if message.is_empty() || message.chars().count() > MAX_COMMIT_MESSAGE_CHARS {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "commit message must be non-empty and at most 5,000 characters" }),
        );
    }
    let (user_name, user_email) = match read_owner_git_identity(&server).await {
        Ok(id) => id,
        Err(reason) => return json_response(StatusCode::CONFLICT, json!({ "error": reason })),
    };
    if let Err(resp) = consume_mutation_nonce(&server, &mreq, "commit") {
        return resp;
    }
    let record = mreq.record;
    let worktree_dir = mreq.worktree_dir;

    let repo_lock = server.chat_repos.repo_mutex(&record.repo);
    let _repo_guard = repo_lock.lock().await;

    if let Some(error) = checkout_branch_mismatch(&server, &worktree_dir, record.branch.as_deref()).await {
        return json_response(StatusCode::CONFLICT, json!({ "error": error }));
    }

    match holds_unresolved_conflict(&server, &worktree_dir).await {
        Ok(true) => {
            return json_response(
                StatusCode::CONFLICT,
                json!({ "error": "Resolve and stage the unmerged files before committing." }),
            );
        }
        Ok(false) => {}
        Err(err) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
    }

    if let Err(err) = run_git_checked(&server, Some(&worktree_dir), &["add", "-A"], false).await {
        return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err }));
    }

    let staged_clean = run_git(&server, Some(&worktree_dir), &["diff", "--cached", "--quiet"], false)
        .await
        .map(|o| o.status.success())
        .unwrap_or(false);
    let merge_in_progress = run_git(&server, Some(&worktree_dir), &["rev-parse", "-q", "--verify", "MERGE_HEAD"], false)
        .await
        .map(|o| o.status.success())
        .unwrap_or(false);
    if staged_clean && !merge_in_progress {
        return json_response(StatusCode::CONFLICT, json!({ "error": "nothing to commit" }));
    }

    let name_cfg = format!("user.name={user_name}");
    let email_cfg = format!("user.email={user_email}");
    let commit_out = match run_git(
        &server,
        Some(&worktree_dir),
        &["-c", &name_cfg, "-c", &email_cfg, "commit", "-m", message],
        false,
    )
    .await
    {
        Ok(out) => out,
        Err(err) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
    };
    if !commit_out.status.success() {
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&commit_out.stderr),
            String::from_utf8_lossy(&commit_out.stdout)
        );
        let lower = combined.to_ascii_lowercase();
        if lower.contains("nothing to commit") || lower.contains("nothing added to commit") {
            return json_response(StatusCode::CONFLICT, json!({ "error": "nothing to commit" }));
        }
        return json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": sanitize_error(combined.trim(), &server.config.state_dir) }),
        );
    }

    let commit_sha = match run_git_checked(&server, Some(&worktree_dir), &["rev-parse", "HEAD"], false).await {
        Ok(s) => s.trim().to_string(),
        Err(err) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
    };
    let numstat = match run_git_checked(
        &server,
        Some(&worktree_dir),
        &[
            "show",
            "--first-parent",
            "--numstat",
            "-z",
            "--no-renames",
            "--format=",
            "HEAD",
        ],
        false,
    )
    .await
    {
        Ok(s) => s,
        Err(err) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
    };
    let files = parse_numstat(&numstat);
    let total_added: u64 = files.iter().filter_map(|f| f.get("added").and_then(Value::as_u64)).sum();
    let total_removed: u64 = files.iter().filter_map(|f| f.get("removed").and_then(Value::as_u64)).sum();

    json_response(
        StatusCode::OK,
        json!({
            "commit": commit_sha,
            "files": files,
            "added": total_added,
            "removed": total_removed,
        }),
    )
}

async fn lookup_forge_repo(server: &Server, base_url: &str, token: &str, repo_name: &str) -> Result<ForgeRepo, Response> {
    let listing = get_or_fetch_listing(server, base_url, token).await.map_err(|err| {
        json_response(
            StatusCode::BAD_GATEWAY,
            json!({ "error": sanitize_error(&err, &server.config.state_dir) }),
        )
    })?;
    listing.into_iter().find(|r| r.repo == repo_name).ok_or_else(|| {
        json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": format!("Repository `{repo_name}` is not in the forge listing.") }),
        )
    })
}

fn anonymity_error_response_for(server: &Server, record: &CheckoutRecord, action: RefusedAction) -> Response {
    record_refused(server, record, action);
    json_response(
        StatusCode::UNPROCESSABLE_ENTITY,
        json!({
            "refused": "anonymity",
            "error": "the anonymity check could not run",
            "reason": "the anonymity check could not run",
        }),
    )
}

/// The commit a push of `head` is scanned from: the forge's copy of `branch` when it is an
/// ancestor of `head`, else `head`'s merge base with the forge's `base`. The count shown in a
/// confirmation and the commits pushed come from this one range.
async fn push_scan_base(server: &Server, worktree_dir: &Path, base: &str, branch: &str, head: &str) -> Result<String, String> {
    let remote_branch_ref = format!("refs/remotes/origin/{branch}");
    let remote_is_ancestor = run_git(
        server,
        Some(worktree_dir),
        &["merge-base", "--is-ancestor", &remote_branch_ref, head],
        false,
    )
    .await
    .map(|o| o.status.success())
    .unwrap_or(false);
    if remote_is_ancestor {
        return Ok(remote_branch_ref);
    }
    let base_ref = format!("refs/remotes/origin/{base}");
    let out = run_git_checked(server, Some(worktree_dir), &["merge-base", &base_ref, head], false).await?;
    Ok(out.trim().to_string())
}

/// The number of commits a push of `head` on `branch` would send (`push_scan_base..head`).
async fn unpushed_count(server: &Server, worktree_dir: &Path, base: &str, branch: &str, head: &str) -> Result<u64, String> {
    let scan_base = push_scan_base(server, worktree_dir, base, branch, head).await?;
    let range = format!("{scan_base}..{head}");
    let out = run_git_checked(server, Some(worktree_dir), &["rev-list", "--count", &range], false).await?;
    out.trim().parse::<u64>().map_err(|_| "git rev-list gave no count".to_string())
}

/// Runs the pre-push anonymity check (when `!forge_repo.private`) and pushes the confirmed commit
/// `head` as `<head>:refs/heads/<branch>` without `--force`, so a commit made after the
/// confirmation is never sent. Caller must hold the repository's mutex.
async fn push_worktree_branch(
    server: &Server,
    settings: &ChatReposSettings,
    record: &CheckoutRecord,
    worktree_dir: &Path,
    forge_repo: &ForgeRepo,
    action: RefusedAction,
    head: &str,
) -> Result<Value, Response> {
    if record.read_only || forge_repo.read_only || forge_repo.archived {
        return Err(read_only_response_for(server, record, action));
    }
    let Some(branch) = record.branch.as_deref() else {
        return Err(read_only_response_for(server, record, action));
    };
    let expected_phone = format!("phone/{}", record.thread);
    if branch != expected_phone && branch != record.base {
        record_refused(server, record, action);
        return Err(json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "refusing to push an unrecognized branch" }),
        ));
    }
    if branch == record.base && !settings.allow_main.iter().any(|r| r == &record.repo) {
        record_refused(server, record, action);
        return Err(json_response(
            StatusCode::FORBIDDEN,
            json!({
                "error": format!(
                    "Working on {1} is not allowed for `{0}`: run `ragon chat repos allow-main {0}` at the node.",
                    record.repo, record.base
                )
            }),
        ));
    }

    let remote_branch_ref = format!("refs/remotes/origin/{branch}");
    let scan_base = push_scan_base(server, worktree_dir, &record.base, branch, head)
        .await
        .map_err(|err| {
            if !forge_repo.private {
                anonymity_error_response_for(server, record, action)
            } else {
                json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err }))
            }
        })?;

    let range = format!("{scan_base}..{head}");
    let rev_list_out = run_git_checked(server, Some(worktree_dir), &["rev-list", "--reverse", &range], false)
        .await
        .map_err(|err| {
            if !forge_repo.private {
                anonymity_error_response_for(server, record, action)
            } else {
                json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err }))
            }
        })?;
    let commits: Vec<&str> = rev_list_out.lines().map(str::trim).filter(|s| !s.is_empty()).collect();

    let mut anonymity_note: Option<&'static str> = None;
    if !forge_repo.private {
        let denylist_res = match user_home_dir(server) {
            Some(home) => match crate::anonymity::load_denylist(&home) {
                Ok(Some(text)) => Ok(Some(text)),
                Ok(None) => crate::anonymity::load_denylist(&server.config.codex_home),
                Err(err) => Err(err),
            },
            None => crate::anonymity::load_denylist(&server.config.codex_home),
        };
        let denylist_text = denylist_res.map_err(|_| anonymity_error_response_for(server, record, action))?;
        match denylist_text {
            None => {
                anonymity_note = Some("no denylist on this node");
            }
            Some(text) => {
                let patterns = crate::anonymity::denylist_patterns(&text);
                if !patterns.is_empty() {
                    let mut findings = Vec::new();
                    for sha in &commits {
                        let meta = run_git_checked(
                            server,
                            Some(worktree_dir),
                            &[
                                "-c",
                                "core.quotePath=false",
                                "show",
                                "-s",
                                "--format=%an%x00%ae%x00%cn%x00%ce%x00%B",
                                sha,
                            ],
                            false,
                        )
                        .await
                        .map_err(|_| anonymity_error_response_for(server, record, action))?;
                        {
                            let mut parts = meta.splitn(5, '\0');
                            let an = parts.next().unwrap_or("");
                            let ae = parts.next().unwrap_or("");
                            let cn = parts.next().unwrap_or("");
                            let ce = parts.next().unwrap_or("");
                            let msg = parts.next().unwrap_or("");
                            let author_blob = format!("{an}\n{ae}\n{cn}\n{ce}");
                            crate::anonymity::scan_metadata(&patterns, "author", &author_blob, &mut findings);
                            crate::anonymity::scan_metadata(&patterns, "commit message", msg, &mut findings);
                        }
                        let names_out = run_git_checked(
                            server,
                            Some(worktree_dir),
                            &[
                                "-c",
                                "core.quotePath=false",
                                "diff-tree",
                                "-m",
                                "--no-commit-id",
                                "--name-only",
                                "-r",
                                "--root",
                                sha,
                            ],
                            false,
                        )
                        .await
                        .map_err(|_| anonymity_error_response_for(server, record, action))?;
                        {
                            let paths: Vec<String> = names_out
                                .lines()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .collect();
                            crate::anonymity::scan_paths(&patterns, &paths, &mut findings);
                        }
                        let patch = run_git_checked(
                            server,
                            Some(worktree_dir),
                            &[
                                "-c",
                                "core.quotePath=false",
                                "diff-tree",
                                "-m",
                                "-r",
                                "-p",
                                "-U0",
                                "--text",
                                "--no-renames",
                                "--no-textconv",
                                "--no-ext-diff",
                                "--root",
                                sha,
                            ],
                            false,
                        )
                        .await
                        .map_err(|_| anonymity_error_response_for(server, record, action))?;
                        crate::anonymity::scan_unified_patch(&patterns, &patch, &mut findings);
                    }
                    if !findings.is_empty() {
                        record_refused(server, record, action);
                        let findings_json: Vec<Value> =
                            findings.iter().map(crate::anonymity::Finding::to_json).collect();
                        return Err(json_response(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            json!({
                                "refused": "anonymity",
                                "findings": findings_json,
                            }),
                        ));
                    }
                }
            }
        }
    }

    let base_git = root_dir(&server.config.codex_home).join(&record.repo).join("base.git");
    let plain_url = strip_url_credentials(&forge_repo.clone_url);
    let _ = run_git(server, Some(&base_git), &["config", "remote.origin.url", &plain_url], false).await;

    let refspec = format!("{head}:refs/heads/{branch}");
    let push_out = run_git(server, Some(worktree_dir), &["push", "origin", &refspec], true)
        .await
        .map_err(|err| {
            record_refused(server, record, action);
            json_response(StatusCode::BAD_GATEWAY, json!({ "refused": "forge", "reason": err }))
        })?;

    if !push_out.status.success() {
        record_refused(server, record, action);
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&push_out.stderr),
            String::from_utf8_lossy(&push_out.stdout)
        )
        .to_ascii_lowercase();
        let non_ff = combined.contains("non-fast-forward")
            || combined.contains("fetch first")
            || combined.contains("[rejected]");
        let reason = if non_ff {
            if branch == record.base {
                "the forge refused the push: the forge's main moved; /update first (the forge's branch moved; /update first)"
            } else {
                "the forge refused the push: the forge's branch moved; /update first"
            }
        } else {
            "the forge refused the push"
        };
        return Err(json_response(
            StatusCode::BAD_GATEWAY,
            json!({
                "refused": "forge",
                "reason": reason,
                "error": reason,
            }),
        ));
    }

    let _ = run_git(server, Some(worktree_dir), &["update-ref", &remote_branch_ref, head], false).await;

    let mut payload = json!({
        "pushed": commits.len(),
        "branch": branch,
    });
    if let Some(note) = anonymity_note {
        payload["anonymity_check"] = json!(note);
    }
    Ok(payload)
}

async fn branch_is_ahead_of_remote(server: &Server, worktree_dir: &Path, branch: &str, head: &str) -> bool {
    let remote_ref = format!("refs/remotes/origin/{branch}");
    let Ok(remote_out) = run_git(server, Some(worktree_dir), &["rev-parse", "--verify", "--quiet", &remote_ref], false).await else {
        return true;
    };
    if !remote_out.status.success() {
        return true;
    }
    let range = format!("{remote_ref}..{head}");
    let Ok(count_str) = run_git_checked(server, Some(worktree_dir), &["rev-list", "--count", &range], false).await else {
        return true;
    };
    count_str.trim().parse::<u64>().unwrap_or(1) > 0
}

/// `POST /api/repos/push {thread, confirm}` (§4.5): runs the anonymity check on non-private
/// repositories and pushes `phone/<thread>` (or the default branch when allowed) to the forge without force.
async fn repo_push(State(server): State<Arc<Server>>, headers: HeaderMap, body: Bytes) -> Response {
    let mreq = match prepare_mutation_request(&server, &headers, &body, "push").await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if mreq.record.read_only {
        return read_only_response_for(&server, &mreq.record, RefusedAction::Push);
    }
    let forge_repo = match lookup_forge_repo(&server, &mreq.base_url, &mreq.token, &mreq.record.repo).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if forge_repo.read_only || forge_repo.archived {
        return read_only_response_for(&server, &mreq.record, RefusedAction::Push);
    }
    if mreq.record.branch.as_deref() == Some(mreq.record.base.as_str())
        && !mreq.settings.allow_main.iter().any(|r| r == &mreq.record.repo)
    {
        record_refused(&server, &mreq.record, RefusedAction::Push);
        return json_response(
            StatusCode::FORBIDDEN,
            json!({
                "error": format!(
                    "Working on {1} is not allowed for `{0}`: run `ragon chat repos allow-main {0}` at the node.",
                    mreq.record.repo, mreq.record.base
                )
            }),
        );
    }
    let repo_lock = server.chat_repos.repo_mutex(&mreq.record.repo);
    let _repo_guard = repo_lock.lock().await;
    let target = match consume_bound_nonce(&server, &mreq, "push").await {
        Ok(target) => target,
        Err(resp) => return resp,
    };

    match push_worktree_branch(
        &server,
        &mreq.settings,
        &mreq.record,
        &mreq.worktree_dir,
        &forge_repo,
        RefusedAction::Push,
        &target.head,
    )
    .await
    {
        Ok(payload) => {
            let commits = payload.get("pushed").and_then(Value::as_u64).unwrap_or(0) as u32;
            server.chat_repos.record_event_for_record(
                &mreq.record,
                mreq.record.app_threads.last().map(String::as_str),
                None,
                RepoEventKind::Pushed { commits },
            );
            json_response(StatusCode::OK, payload)
        }
        Err(resp) => resp,
    }
}

/// `POST /api/repos/update {thread, confirm, abort?}` (§4.6): fetches `base.git` and merges
/// `origin/<default>` into the worktree, or aborts an in-progress merge when `abort: true`.
async fn repo_update(State(server): State<Arc<Server>>, headers: HeaderMap, body: Bytes) -> Response {
    let mreq = match prepare_mutation_request(&server, &headers, &body, "update").await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if mreq.record.read_only {
        return read_only_response_for(&server, &mreq.record, RefusedAction::Update);
    }
    let forge_repo = match lookup_forge_repo(&server, &mreq.base_url, &mreq.token, &mreq.record.repo).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if forge_repo.read_only || forge_repo.archived {
        return read_only_response_for(&server, &mreq.record, RefusedAction::Update);
    }
    if let Err(resp) = consume_mutation_nonce(&server, &mreq, "update") {
        return resp;
    }
    let record = mreq.record;
    let worktree_dir = mreq.worktree_dir;

    let repo_lock = server.chat_repos.repo_mutex(&record.repo);
    let _repo_guard = repo_lock.lock().await;

    let abort = mreq.request.get("abort").and_then(Value::as_bool).unwrap_or(false);
    if abort {
        return match run_git_checked(&server, Some(&worktree_dir), &["merge", "--abort"], false).await {
            Ok(_) => json_response(StatusCode::OK, json!({ "aborted": true })),
            Err(err) => json_response(StatusCode::CONFLICT, json!({ "error": err })),
        };
    }

    let base_git = root_dir(&server.config.codex_home).join(&record.repo).join("base.git");
    if let Err(err) = sync_base_clone(&server, &base_git, &forge_repo).await {
        return json_response(StatusCode::BAD_GATEWAY, json!({ "error": err }));
    }

    // The merge commit is the owner's, as a commit is (§4.4).
    let (user_name, user_email) = match read_owner_git_identity(&server).await {
        Ok(identity) => identity,
        Err(err) => return json_response(StatusCode::CONFLICT, json!({ "error": err })),
    };
    let name_cfg = format!("user.name={user_name}");
    let email_cfg = format!("user.email={user_email}");
    let target_ref = format!("refs/remotes/origin/{}", record.base);
    let merge_args = ["-c", name_cfg.as_str(), "-c", email_cfg.as_str(), "merge", "--no-edit", target_ref.as_str()];
    let merge_out = match run_git(&server, Some(&worktree_dir), &merge_args, false).await {
        Ok(out) => out,
        Err(err) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
    };

    if merge_out.status.success() {
        return json_response(StatusCode::OK, json!({ "updated": true, "conflicts": [] }));
    }

    let unmerged_out = run_git_checked(
        &server,
        Some(&worktree_dir),
        &["diff", "--name-only", "--diff-filter=U"],
        false,
    )
    .await
    .unwrap_or_default();
    let conflicts: Vec<String> = unmerged_out
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if !conflicts.is_empty() {
        return json_response(StatusCode::CONFLICT, json!({ "conflicts": conflicts }));
    }

    let detail = String::from_utf8_lossy(&merge_out.stderr);
    json_response(
        StatusCode::CONFLICT,
        json!({
            "error": sanitize_error(detail.trim(), &server.config.state_dir),
            "conflicts": [],
        }),
    )
}

/// Finds an open pull request on the forge whose `head.ref` is `branch`, or creates one titled
/// `"phone/<thread> from <repo>"` (never using the thread's name or any message text).
async fn find_or_create_open_pr(
    base_url: &str,
    token: &str,
    repo_name: &str,
    branch: &str,
    base_branch: &str,
    thread: &str,
) -> Result<u64, String> {
    let mut page_size = 0usize;
    for page in 1usize.. {
        let list_path = format!("/api/v1/repos/{repo_name}/pulls?state=open&limit=50&page={page}");
        let (status, body) = forge_get(base_url, &list_path, token, FORGE_TIMEOUT).await?;
        if status != 200 {
            return Err(format!(
                "forge returned HTTP {status} when listing pull requests"
            ));
        }
        let parsed: Value = serde_json::from_slice(&body)
            .map_err(|_| "forge returned invalid JSON for pulls".to_string())?;
        let items = parsed
            .as_array()
            .or_else(|| parsed.get("data").and_then(Value::as_array))
            .ok_or_else(|| "forge pulls response was not a list".to_string())?;

        for item in items {
            let head_ref = item
                .get("head")
                .and_then(|h| h.get("ref").and_then(Value::as_str).or_else(|| h.as_str()))
                .unwrap_or("");
            let base_ref = item
                .get("base")
                .and_then(|b| b.get("ref").and_then(Value::as_str).or_else(|| b.as_str()))
                .unwrap_or("");
            if head_ref == branch
                && base_ref == base_branch
                && let Some(num) = item
                    .get("number")
                    .or_else(|| item.get("index"))
                    .and_then(Value::as_u64)
            {
                return Ok(num);
            }
        }
        // As in `fetch_forge_repos`: only an empty or a shorter page is the last.
        page_size = page_size.max(items.len());
        if items.is_empty() || items.len() < page_size {
            break;
        }
    }

    let create_path = format!("/api/v1/repos/{repo_name}/pulls");
    let title = format!("phone/{thread} from {repo_name}");
    let create_body = json!({
        "head": branch,
        "base": base_branch,
        "title": title,
    });
    let (c_status, c_body) = forge_post(base_url, &create_path, token, &create_body, FORGE_TIMEOUT).await?;
    if c_status != 200 && c_status != 201 {
        return Err(format!("forge returned HTTP {c_status} when creating pull request"));
    }
    let created: Value = serde_json::from_slice(&c_body).map_err(|_| "forge returned invalid JSON for created pull request".to_string())?;
    created
        .get("number")
        .or_else(|| created.get("index"))
        .and_then(Value::as_u64)
        .ok_or_else(|| "forge pull request response missing number".to_string())
}

/// A pull request from the base branch into itself cannot exist: refused before anything is pushed.
fn base_branch_pr_response(
    server: &Server,
    record: &CheckoutRecord,
    action: RefusedAction,
) -> Response {
    record_refused(server, record, action);
    json_response(
        StatusCode::BAD_REQUEST,
        json!({ "error": format!("this checkout is on {}: a pull request needs a phone branch", record.base) }),
    )
}

/// `POST /api/repos/pr {thread, confirm}` (§4.6): pushes if the local branch is ahead of the
/// forge's, then finds or opens a pull request and answers `{number, url}` with the relative
/// `/forge/<owner>/<repo>/pulls/<number>` proxy path.
async fn repo_pr(State(server): State<Arc<Server>>, headers: HeaderMap, body: Bytes) -> Response {
    let mreq = match prepare_mutation_request(&server, &headers, &body, "pr").await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if mreq.record.read_only {
        return read_only_response_for(&server, &mreq.record, RefusedAction::Pr);
    }
    let forge_repo = match lookup_forge_repo(&server, &mreq.base_url, &mreq.token, &mreq.record.repo).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if forge_repo.read_only || forge_repo.archived {
        return read_only_response_for(&server, &mreq.record, RefusedAction::Pr);
    }
    let Some(branch) = mreq.record.branch.clone() else {
        return read_only_response_for(&server, &mreq.record, RefusedAction::Pr);
    };
    if branch == mreq.record.base {
        return base_branch_pr_response(&server, &mreq.record, RefusedAction::Pr);
    }
    let repo_lock = server.chat_repos.repo_mutex(&mreq.record.repo);
    let _repo_guard = repo_lock.lock().await;
    let target = match consume_bound_nonce(&server, &mreq, "pr").await {
        Ok(target) => target,
        Err(resp) => return resp,
    };

    if branch_is_ahead_of_remote(&server, &mreq.worktree_dir, &branch, &target.head).await
        && let Err(resp) = push_worktree_branch(
            &server,
            &mreq.settings,
            &mreq.record,
            &mreq.worktree_dir,
            &forge_repo,
            RefusedAction::Pr,
            &target.head,
        )
        .await
    {
        return resp;
    }

    let number = match find_or_create_open_pr(
        &mreq.base_url,
        &mreq.token,
        &mreq.record.repo,
        &branch,
        &mreq.record.base,
        &mreq.record.thread,
    )
    .await
    {
        Ok(n) => n,
        Err(err) => {
            return json_response(
                StatusCode::BAD_GATEWAY,
                json!({ "error": sanitize_error(&err, &server.config.state_dir) }),
            );
        }
    };
    let url = format!("/forge/{}/pulls/{number}", mreq.record.repo);
    json_response(StatusCode::OK, json!({ "number": number, "url": url }))
}

/// `POST /api/repos/merge {thread, confirm}` (§4.6): pushes if ahead, opens a pull request if none
/// exists, checks combined commit status and PR mergeability, and merges via the forge API.
async fn repo_merge(State(server): State<Arc<Server>>, headers: HeaderMap, body: Bytes) -> Response {
    let mreq = match prepare_mutation_request(&server, &headers, &body, "merge").await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if mreq.record.read_only {
        return read_only_response_for(&server, &mreq.record, RefusedAction::Merge);
    }
    let forge_repo = match lookup_forge_repo(&server, &mreq.base_url, &mreq.token, &mreq.record.repo).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if forge_repo.read_only || forge_repo.archived {
        return read_only_response_for(&server, &mreq.record, RefusedAction::Merge);
    }
    let Some(branch) = mreq.record.branch.clone() else {
        return read_only_response_for(&server, &mreq.record, RefusedAction::Merge);
    };
    if branch == mreq.record.base {
        return base_branch_pr_response(&server, &mreq.record, RefusedAction::Merge);
    }
    let repo_lock = server.chat_repos.repo_mutex(&mreq.record.repo);
    let _repo_guard = repo_lock.lock().await;
    let target = match consume_bound_nonce(&server, &mreq, "merge").await {
        Ok(target) => target,
        Err(resp) => return resp,
    };
    let base_url = mreq.base_url;
    let token = mreq.token;
    let record = mreq.record;
    let worktree_dir = mreq.worktree_dir;
    let head_sha = target.head;

    if branch_is_ahead_of_remote(&server, &worktree_dir, &branch, &head_sha).await
        && let Err(resp) = push_worktree_branch(
            &server,
            &mreq.settings,
            &record,
            &worktree_dir,
            &forge_repo,
            RefusedAction::Merge,
            &head_sha,
        )
        .await
    {
        return resp;
    }

    let pr_number = match find_or_create_open_pr(&base_url, &token, &record.repo, &branch, &record.base, &record.thread).await {
        Ok(n) => n,
        Err(err) => {
            return json_response(
                StatusCode::BAD_GATEWAY,
                json!({ "error": sanitize_error(&err, &server.config.state_dir) }),
            );
        }
    };

    let status_path = format!("/api/v1/repos/{}/commits/{head_sha}/status", record.repo);
    match forge_get(&base_url, &status_path, &token, FORGE_TIMEOUT).await {
        Ok((200, s_body)) => {
            if let Ok(status_json) = serde_json::from_slice::<Value>(&s_body) {
                let state = status_json.get("state").and_then(Value::as_str).unwrap_or("");
                let total_count = status_json
                    .get("total_count")
                    .and_then(Value::as_u64)
                    .or_else(|| status_json.get("statuses").and_then(Value::as_array).map(|a| a.len() as u64))
                    .unwrap_or(0);
                if state == "failure" || state == "error" {
                    record_refused(&server, &record, RefusedAction::Merge);
                    return json_response(StatusCode::CONFLICT, json!({ "error": "a required check is red" }));
                }
                if state == "pending" && total_count > 0 {
                    record_refused(&server, &record, RefusedAction::Merge);
                    return json_response(StatusCode::CONFLICT, json!({ "error": "checks are still running" }));
                }
            }
        }
        Ok((code, _)) => {
            return json_response(
                StatusCode::BAD_GATEWAY,
                json!({ "error": format!("forge returned HTTP {code} for commit status") }),
            );
        }
        Err(err) => {
            return json_response(
                StatusCode::BAD_GATEWAY,
                json!({ "error": sanitize_error(&err, &server.config.state_dir) }),
            );
        }
    }

    let pr_path = format!("/api/v1/repos/{}/pulls/{pr_number}", record.repo);
    // Forgejo answers `mergeable: false` while it checks a pull request just opened or pushed to:
    // read it again a few times before calling that a conflict.
    for read in 1..=MERGEABLE_READS {
        match forge_get(&base_url, &pr_path, &token, FORGE_TIMEOUT).await {
            Ok((200, p_body)) => {
                let pr_json = serde_json::from_slice::<Value>(&p_body).unwrap_or(Value::Null);
                let pr_head = pr_json.pointer("/head/sha").and_then(Value::as_str);
                let pr_base = pr_json.pointer("/base/ref").and_then(Value::as_str);
                if pr_head.is_some_and(|sha| sha != head_sha)
                    || pr_base.is_some_and(|base| base != record.base)
                {
                    return confirmation_moved_response();
                }
                if pr_json.get("mergeable").and_then(Value::as_bool) != Some(false) {
                    break;
                }
                if read == MERGEABLE_READS {
                    record_refused(&server, &record, RefusedAction::Merge);
                    return json_response(
                        StatusCode::CONFLICT,
                        json!({ "error": format!("conflicts with {}: /update, then /merge", record.base) }),
                    );
                }
                tokio::time::sleep(MERGEABLE_RECHECK).await;
            }
            Ok((code, _)) => {
                return json_response(
                    StatusCode::BAD_GATEWAY,
                    json!({ "error": format!("forge returned HTTP {code} for pull request details") }),
                );
            }
            Err(err) => {
                return json_response(
                    StatusCode::BAD_GATEWAY,
                    json!({ "error": sanitize_error(&err, &server.config.state_dir) }),
                );
            }
        }
    }

    let merge_path = format!("/api/v1/repos/{}/pulls/{pr_number}/merge", record.repo);
    match forge_post(&base_url, &merge_path, &token, &json!({ "Do": "merge", "head_commit_id": head_sha }), FORGE_TIMEOUT).await {
        Ok((200 | 204, _)) => {
            server.chat_repos.record_event_for_record(
                &record,
                record.app_threads.last().map(String::as_str),
                None,
                RepoEventKind::Merged {
                    branch: branch.clone(),
                    into: record.base.clone(),
                },
            );
            json_response(
                StatusCode::OK,
                json!({
                    "merged": true,
                    "branch": branch,
                    "into": record.base,
                }),
            )
        }
        Ok((405 | 409, _)) => {
            record_refused(&server, &record, RefusedAction::Merge);
            json_response(
                StatusCode::CONFLICT,
                json!({ "error": format!("conflicts with {}: /update, then /merge", record.base) }),
            )
        }
        Ok((code, _)) => json_response(
            StatusCode::BAD_GATEWAY,
            json!({ "error": format!("forge returned HTTP {code} when merging pull request") }),
        ),
        Err(err) => json_response(
            StatusCode::BAD_GATEWAY,
            json!({ "error": sanitize_error(&err, &server.config.state_dir) }),
        ),
    }
}

async fn is_branch_checked_out_in_other_worktree(
    server: &Server,
    base_git: &Path,
    current_worktree: &Path,
    branch: &str,
) -> Result<bool, String> {
    let out = run_git_checked(server, Some(base_git), &["worktree", "list", "--porcelain"], false).await?;
    let target_ref = format!("refs/heads/{branch}");
    let mut wt_path: Option<PathBuf> = None;
    let mut wt_branch: Option<String> = None;

    let matches_other = |path: &Option<PathBuf>, br: &Option<String>| -> bool {
        if let (Some(p), Some(b)) = (path, br)
            && b == &target_ref
            && !same_worktree_dir(p, current_worktree)
            && !same_worktree_dir(p, base_git)
        {
            return true;
        }
        false
    };

    for line in out.lines() {
        if line.trim().is_empty() {
            if matches_other(&wt_path, &wt_branch) {
                return Ok(true);
            }
            wt_path = None;
            wt_branch = None;
        } else if let Some(rest) = line.strip_prefix("worktree ") {
            wt_path = Some(PathBuf::from(rest.trim()));
        } else if let Some(rest) = line.strip_prefix("branch ") {
            wt_branch = Some(rest.trim().to_string());
        }
    }
    if matches_other(&wt_path, &wt_branch) {
        return Ok(true);
    }
    Ok(false)
}

/// Reconcile the checkout record even if the worktree was already on the default branch.
async fn save_main_checkout(server: &Server, record: &CheckoutRecord) -> Result<(), (StatusCode, String)> {
    let _idx_guard = server.chat_repos.index_lock.lock().await;
    let _io_guard = server.chat_repos.index_io_lock.lock().unwrap_or_else(|p| p.into_inner());
    let mut records = load_index_to_change(&server.config.codex_home)
        .map_err(|err| (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
    let item = records.iter_mut().find(|r| r.thread == record.thread).ok_or_else(|| {
        (StatusCode::NOT_FOUND, format!("No checkout `{}` for `{}`.", record.thread, record.repo))
    })?;
    item.branch = Some(record.base.clone());
    item.last_used = now_secs();
    save_index(&server.config.codex_home, &records)
        .map_err(|err| (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))
}

/// `POST /api/repos/main {thread, confirm}` (§3.3): switches the thread's checkout to the
/// repository's default branch (`record.base`) when the repository is listed in
/// `[chat_repos] allow_main`, the branch is not checked out in another worktree, and the worktree
/// has no uncommitted changes or local default-branch commits missing from the forge.
async fn repo_main(State(server): State<Arc<Server>>, headers: HeaderMap, body: Bytes) -> Response {
    let mreq = match prepare_mutation_request(&server, &headers, &body, "main").await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if mreq.record.read_only {
        return read_only_response_for(&server, &mreq.record, RefusedAction::Branch);
    }
    if !mreq.settings.allow_main.iter().any(|r| r == &mreq.record.repo) {
        record_refused(&server, &mreq.record, RefusedAction::Branch);
        return json_response(
            StatusCode::FORBIDDEN,
            json!({
                "error": format!(
                    "Working on main is not allowed for `{0}`: run `ragon chat repos allow-main {0}` at the node.",
                    mreq.record.repo
                )
            }),
        );
    }

    let forge_repo = match lookup_forge_repo(&server, &mreq.base_url, &mreq.token, &mreq.record.repo).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if forge_repo.read_only || forge_repo.archived {
        return read_only_response_for(&server, &mreq.record, RefusedAction::Branch);
    }
    let record = mreq.record.clone();
    let worktree_dir = mreq.worktree_dir.clone();
    let default_branch = record.base.clone();
    let repo_lock = server.chat_repos.repo_mutex(&record.repo);
    let _repo_guard = repo_lock.lock().await;

    let prev_branch = run_git(&server, Some(&worktree_dir), &["symbolic-ref", "-q", "HEAD"], false)
        .await
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().strip_prefix("refs/heads/").map(str::to_owned));
    if prev_branch.as_deref() == Some(default_branch.as_str()) {
        // A manual checkout or an earlier failed save can leave the record behind HEAD.
        if record.branch.as_deref() != Some(default_branch.as_str()) {
            if let Err(resp) = consume_mutation_nonce(&server, &mreq, "main") {
                return resp;
            }
            if let Err((status, err)) = save_main_checkout(&server, &record).await {
                return json_response(status, json!({ "error": err }));
            }
        }
        return json_response(StatusCode::OK, json!({ "repo": record.repo, "branch": default_branch }));
    }

    let uncommitted = match uncommitted_stats(&server, &worktree_dir).await {
        Ok(u) => u,
        Err(err) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
    };
    if !uncommitted.is_empty() {
        return json_response(
            StatusCode::CONFLICT,
            json!({ "error": "worktree has uncommitted changes; commit or discard them before switching to main" }),
        );
    }

    let base_git = root_dir(&server.config.codex_home).join(&record.repo).join("base.git");
    if let Err(err) = sync_base_clone(&server, &base_git, &forge_repo).await {
        return json_response(StatusCode::BAD_GATEWAY, json!({ "error": err }));
    }

    match is_branch_checked_out_in_other_worktree(&server, &base_git, &worktree_dir, &default_branch).await {
        Ok(true) => {
            return json_response(
                StatusCode::CONFLICT,
                json!({
                    "error": format!(
                        "`{default_branch}` is already checked out in another worktree of `{}`.",
                        record.repo
                    )
                }),
            );
        }
        Err(err) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
        Ok(false) => {}
    }

    if let Err(err) = {
        let _io_guard = server.chat_repos.index_io_lock.lock().unwrap_or_else(|p| p.into_inner());
        load_index_to_change(&server.config.codex_home)
    } {
        return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err.to_string() }));
    }

    let prev_head = match run_git_checked(&server, Some(&worktree_dir), &["rev-parse", "--verify", "HEAD"], false).await {
        Ok(out) => out.trim().to_string(),
        Err(err) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
    };
    let default_ref = format!("refs/heads/{default_branch}");
    let prev_default_tip = match run_git(&server, Some(&base_git), &["rev-parse", "--verify", "--quiet", &default_ref], false).await {
        Ok(out) if out.status.success() => Some(String::from_utf8_lossy(&out.stdout).trim().to_string()),
        Ok(out) if out.status.code() == Some(1) => None,
        _ => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": "could not read the local default branch" })),
    };
    let remote_default = format!("refs/remotes/origin/{default_branch}");
    let remote_tip = match run_git_checked(&server, Some(&base_git), &["rev-parse", "--verify", &remote_default], false).await {
        Ok(out) => out.trim().to_string(),
        Err(err) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
    };
    if let Some(tip) = prev_default_tip.as_deref() {
        match run_git(&server, Some(&base_git), &["merge-base", "--is-ancestor", tip, &remote_tip], false).await {
            Ok(out) if out.status.success() => {}
            Ok(out) if out.status.code() == Some(1) => {
                let error = crate::access_i18n::text_with(
                    "access.repos.mainUnpushed",
                    crate::access_i18n::locale(&headers),
                    &[("branch", &default_branch)],
                );
                return json_response(StatusCode::CONFLICT, json!({ "error": error, "code": "main_has_unpushed_commits" }));
            }
            _ => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": "could not compare the local and remote default branches" })),
        }
    }

    if let Err(resp) = consume_mutation_nonce(&server, &mreq, "main") {
        return resp;
    }

    // Only create a missing branch. An existing branch can move forward only through
    // Git's fast-forward check, even if a writer moved it after our ancestry check.
    let checkout: &[&str] = if prev_default_tip.is_some() {
        &["checkout", "--no-guess", &default_branch]
    } else {
        &["checkout", "-b", &default_branch, "--no-track", &remote_tip]
    };
    if let Err(err) = run_git_checked(&server, Some(&worktree_dir), checkout, false).await {
        return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err }));
    }

    let mut moved_default = prev_default_tip.is_none();
    let result = async {
        if let Some(tip) = prev_default_tip.as_deref()
            && tip != remote_tip
        {
            run_git_checked(
                &server,
                Some(&worktree_dir),
                &["merge", "--ff-only", "--no-squash", "--no-autostash", "--no-verify-signatures", &remote_tip],
                false,
            )
            .await
            .map_err(|err| (StatusCode::INTERNAL_SERVER_ERROR, err))?;
            moved_default = true;
        }
        save_main_checkout(&server, &record).await
    }
    .await;
    if let Err((status, err)) = result {
        let rollback = async {
            let checkout: &[&str] = match prev_branch.as_deref() {
                Some(branch) => &["checkout", "--no-guess", branch],
                None => &["checkout", "--detach", &prev_head],
            };
            run_git_checked(&server, Some(&worktree_dir), checkout, false)
                .await
                .map_err(|detail| format!("git checkout of `{}`: {detail}", prev_branch.as_deref().unwrap_or(&prev_head)))?;
            // Restore only the tip this switch installed, after leaving the default branch.
            if moved_default {
                let update: &[&str] = match prev_default_tip.as_deref() {
                    Some(tip) => &["update-ref", &default_ref, tip, &remote_tip],
                    None => &["update-ref", "-d", &default_ref, &remote_tip],
                };
                run_git_checked(&server, Some(&base_git), update, false)
                    .await
                    .map_err(|detail| format!("git update-ref of `{default_ref}`: {detail}"))?;
            }
            Ok::<(), String>(())
        }
        .await;
        if let Err(detail) = rollback {
            return json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": format!("{err}; rollback failed during {detail}") }),
            );
        }
        return json_response(status, json!({ "error": err }));
    }

    json_response(
        StatusCode::OK,
        json!({
            "repo": record.repo,
            "branch": default_branch,
        }),
    )
}

/// `POST /api/repos/budget {thread, add, confirm}` (§7.2, §12.1): raises the chat's daily token
/// budget by `add` (`1..=100,000,000`) until local midnight on the node.
async fn repo_budget(State(server): State<Arc<Server>>, headers: HeaderMap, body: Bytes) -> Response {
    let mreq = match prepare_mutation_request(&server, &headers, &body, "budget").await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(add) = mreq
        .request
        .get("add")
        .and_then(Value::as_u64)
        .filter(|&n| (1..=crate::repo_limits::MAX_BUDGET_RAISE).contains(&n))
    else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "add must be between 1 and 100,000,000" }),
        );
    };
    if let Err(resp) = consume_mutation_nonce(&server, &mreq, "budget") {
        return resp;
    }
    let (used, limit, resets_at) = server
        .chat_repos
        .raise_budget(&mreq.record, mreq.settings.tokens_per_day, add);
    json_response(
        StatusCode::OK,
        json!({
            "used": used,
            "limit": limit,
            "resets_at": resets_at,
        }),
    )
}

fn record_airgapped_on(record: &CheckoutRecord, worktree_dir: &Path) -> bool {
    if crate::server::thread_airgapped_on(Some(&record.thread), Some(worktree_dir)) {
        return true;
    }
    record
        .app_threads
        .iter()
        .any(|tid| crate::server::thread_airgapped_on(Some(tid), Some(worktree_dir)))
}

/// The answer to a messenger bridge asking to change Full Access: only the page does (§6.3).
fn full_access_bridge_refusal() -> Response {
    json_response(
        StatusCode::FORBIDDEN,
        json!({ "error": "Full Access is changed only in the page, never through a messenger bridge" }),
    )
}

/// `POST /api/repos/access {thread, level, typed?, confirm?}` (§6.3, §4.7): grants or ends in-memory
/// Full Access for a phone repository checkout. Never from a messenger bridge (a `bridge=1`
/// session or a Signal bridge device).
/// - `level: "full"` needs the node's `[chat_repos] full_access` on, a writable checkout, its air
///   gap off, `typed` exactly `FULL ACCESS <org>/<repo>` and a single-use `access` nonce, which is
///   spent only once every other check passed.
/// - `level: "workspace"` needs no nonce and no forge: ending Full Access must work when anything
///   else is down. The checkout's threads are taken back to their sandbox at once
///   (`reset_checkout_sandbox`), not only at their next turn.
async fn repo_access(
    State(server): State<Arc<Server>>,
    caller: Option<axum::Extension<crate::server::AdmittedCaller>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if crate::server::AdmittedCaller::is_bridge(caller) {
        return full_access_bridge_refusal();
    }
    let level = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|request| request.get("level").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default();
    match level.as_str() {
        "workspace" => {
            if let Err(resp) = require_control_caller_with_session(&server, &headers) {
                return resp;
            }
            let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let thread = request.get("thread").and_then(Value::as_str).unwrap_or("").trim();
            let (record, worktree_dir) = match find_checked_out_thread(&server, thread) {
                Ok(found) => found,
                Err(resp) => return resp,
            };
            server.chat_repos.revoke_full_access(&record.thread);
            server.chat_repos.take_sandbox_reset_due(&record.thread);
            reset_checkout_sandbox(&server, &record, &worktree_dir, None).await;
            json_response(StatusCode::OK, json!({ "level": "workspace" }))
        }
        "full" => {
            let mreq = match prepare_mutation_request(&server, &headers, &body, "access").await {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            if !mreq.settings.full_access {
                server.chat_repos.clear_full_access();
                return json_response(
                    StatusCode::FORBIDDEN,
                    json!({
                        "error": "Full Access is off for phone threads; turn it on at the node with `ragon chat repos full-access on`"
                    }),
                );
            }
            if mreq.record.read_only {
                return read_only_response();
            }
            if record_airgapped_on(&mreq.record, &mreq.worktree_dir) {
                return json_response(
                    StatusCode::FORBIDDEN,
                    json!({
                        "error": "Full Access runs commands with no sandbox, and the sandbox is what takes their network away, so the two are incompatible"
                    }),
                );
            }
            let expected = format!("FULL ACCESS {}", mreq.record.repo);
            let typed = mreq.request.get("typed").and_then(Value::as_str).unwrap_or("");
            if typed != expected {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    json!({ "error": format!("type {expected} exactly") }),
                );
            }
            if let Err(resp) = consume_mutation_nonce(&server, &mreq, "access") {
                return resp;
            }
            crate::public_log::admin_action("full-access");
            server.chat_repos.grant_full_access(&mreq.record.thread);
            json_response(StatusCode::OK, json!({ "level": "full" }))
        }
        _ => json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "level must be workspace or full" }),
        ),
    }
}

/// How long ending Full Access waits for each answer of the app-server.
const RESET_ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

/// The `owner_tab` of a turn watch whose last tab closed, until the sweep claims it.
const NO_TAB: u64 = u64::MAX;

/// How often the server checks that every Full Access grant still stands (`sweep_full_access`).
pub const FULL_ACCESS_SWEEP_INTERVAL: Duration = Duration::from_secs(5);

/// Ends the Full Access that no longer stands, at most `FULL_ACCESS_SWEEP_INTERVAL` after the
/// node took it away. `effective_full_access` drops a grant only when something evaluates it, and
/// turning `[chat_repos] full_access` off or the air gap on is a file a CLI writes, so without this
/// a thread would keep its unsandboxed `sandboxPolicy` through reviews, queued messages and a
/// goal's turns. Every grant held is checked against the settings read now, and every checkout
/// whose grant was dropped, here or anywhere else, has its threads taken back to their sandbox,
/// interrupting only a turn started before the grant was dropped (a turn started after it was
/// started with the sandbox). Nothing is read and nothing connects while no grant was held.
///
/// The same sweep starts a follower for each repository turn that no tab follows any more.
pub async fn sweep_full_access(server: &Arc<Server>) {
    // A watch can be removed by a path that does not write the busy marker.
    if server.marker_path().exists() {
        server.sync_busy();
    }
    for (follower, thread, turn) in server.chat_repos.claim_orphaned_turns() {
        tokio::spawn(follow_orphaned_turn(server.clone(), follower, thread, turn));
    }
    let codex_home = &server.config.codex_home;
    let granted = server.chat_repos.full_access_granted_threads();
    if !granted.is_empty() {
        let settings = ChatReposSettings::load_from(server.config.user_config.as_deref());
        let records = load_index(codex_home);
        for thread in granted {
            match records.iter().find(|r| r.thread == thread) {
                Some(record) => {
                    server.chat_repos.effective_full_access(&settings, record);
                }
                None => server.chat_repos.revoke_full_access(&thread),
            }
        }
    }
    let due = server.chat_repos.take_sandbox_resets_due();
    if due.is_empty() {
        return;
    }
    let records = load_index(codex_home);
    for (thread, dropped_at) in due {
        if let Some(record) = records.iter().find(|r| r.thread == thread) {
            reset_checkout_sandbox(server, record, Path::new(&record.dir), Some(dropped_at)).await;
        }
    }
}

/// Takes a checkout's app-server threads back to their sandbox now that its Full Access ended.
/// A turn's `sandboxPolicy` holds for the turns after it, so without this a thread would keep
/// running with no sandbox until its next `turn/start`, through a review, a queued message or a
/// goal's own turns. Over a connection of its own: `thread/settings/update` with the sandbox the
/// policy writes on a repository turn, and `turn/interrupt` for a turn still running. With no
/// app-server listening no thread is loaded, and the next resume pins the sandbox anyway. With
/// `started_before` (a Unix second), a running turn is interrupted only when it started before it.
async fn reset_checkout_sandbox(server: &Server, record: &CheckoutRecord, worktree_dir: &Path, started_before: Option<u64>) {
    if record.app_threads.is_empty() {
        return;
    }
    let Ok(mut upstream) = server.app_server.connect_once().await else {
        return;
    };
    let Some(mut next_id) = initialize_own(&mut upstream, "ragon-web-reset").await else {
        return;
    };
    for thread in &record.app_threads {
        let sandbox = repo_turn_sandbox(server, record, worktree_dir, thread);
        reset_ask(&mut upstream, &mut next_id, "thread/settings/update", json!({ "threadId": thread, "sandboxPolicy": sandbox })).await;
        let turns = reset_ask(&mut upstream, &mut next_id, "thread/turns/list", json!({ "threadId": thread, "limit": 1, "sortDirection": "desc" })).await;
        let running = turns
            .as_ref()
            .and_then(|answer| answer.pointer("/result/data/0"))
            .filter(|turn| turn.get("status").and_then(Value::as_str) == Some("inProgress"))
            .filter(|turn| match (started_before, turn.get("startedAt").and_then(Value::as_u64)) {
                (Some(before), Some(started)) => started < before,
                _ => true,
            })
            .and_then(|turn| turn.get("id").and_then(Value::as_str))
            .map(str::to_string);
        if let Some(turn) = running {
            reset_ask(&mut upstream, &mut next_id, "turn/interrupt", json!({ "threadId": thread, "turnId": turn })).await;
        }
    }
    let _ = upstream.close(None).await;
}

/// Initializes a connection of the server's own under the client name `name` and returns the id
/// counter of `reset_ask` on it.
async fn initialize_own(upstream: &mut crate::app_server::Upstream, name: &str) -> Option<u64> {
    use futures::SinkExt;
    use tokio_tungstenite::tungstenite::Message;

    let mut next_id: u64 = 0;
    let initialize = json!({
        "clientInfo": { "name": name, "title": null, "version": env!("CARGO_PKG_VERSION") },
        "capabilities": { "experimentalApi": true },
    });
    reset_ask(upstream, &mut next_id, "initialize", initialize).await?;
    let _ = upstream
        .send(Message::Text(json!({ "method": "initialized" }).to_string().into()))
        .await;
    Some(next_id)
}

/// Holds the bounds of `turn` after its last tab closed, over a connection of the server's own,
/// until the turn ends. A watch ends when the app-server says the turn is no longer running, its
/// thread is idle or not loaded, or the web process observes that its app-server child exited. When it cannot
/// establish what happened, the follower leaves the watch to the next sweep.
/// While the resume or the turn list fails, each sweep holds the turn to its bounds once.
async fn follow_orphaned_turn(server: Arc<Server>, follower: crate::relay::Shared, thread: String, turn: String) {
    follow_turn(&server, &follower, &thread, &turn).await;
    // As a closing tab: to a page that follows the thread by now, or back to the sweep.
    server.forget_tab(follower.tab_id);
}

/// Feeds the watch of `turn` what a tab would: the thread's notifications and the passing time.
async fn follow_turn(server: &Server, follower: &crate::relay::Shared, thread: &str, turn: &str) -> Option<()> {
    use futures::SinkExt;
    use futures::StreamExt;
    use tokio_tungstenite::tungstenite::Message;

    // None is started for this.
    let mut upstream = match server.app_server.connect_once().await {
        Ok(upstream) => upstream,
        Err(_) => {
            if server.app_server.child_has_exited() {
                server.chat_repos.remove_turn_watch(Some(turn), thread);
            }
            return None;
        }
    };
    let mut next_id = initialize_own(&mut upstream, "ragon-web-bounds").await?;
    // What the app-server says while it is being asked is applied after the list, never dropped.
    let mut missed = Vec::new();
    // With the resume the newest turn, in full: the app-server merges the live turn into that page, running
    // commands among its items. A turn list of a paginated thread holds only what is stored, not those.
    let page = json!({ "limit": 1, "sortDirection": "desc", "itemsView": "full" });
    let resume = json!({ "threadId": thread, "excludeTurns": true, "initialTurnsPage": page });
    let resumed = ask_keeping(&mut upstream, &mut next_id, "thread/resume", resume, &mut missed).await;
    // Asked after the resume, so a turn that ends from here on is reported by a notification.
    let list = json!({ "threadId": thread, "limit": 1, "sortDirection": "desc" });
    let turns = ask_keeping(&mut upstream, &mut next_id, "thread/turns/list", list, &mut missed).await;
    let listed = turns.as_ref().and_then(|turns| turns.pointer("/result/data")).and_then(Value::as_array);
    let is_turn = |found: &&Value| found.get("id").and_then(Value::as_str) == Some(turn);
    let live = resumed.as_ref().and_then(|resumed| resumed.pointer("/result/initialTurnsPage/data/0")).filter(is_turn);
    let answered = resumed.as_ref().is_some_and(|resumed| resumed.get("result").is_some());
    // The turn may run and not be stored yet: then only the resume has it.
    let found = listed.and_then(|listed| listed.first().filter(is_turn).or(live));
    let running = match found {
        Some(found) => found.get("status").and_then(Value::as_str) == Some("inProgress"),
        None if listed.is_some() && answered => false,
        // A refusal or no answer says nothing of the turn. A thread that is not loaded runs none.
        None => {
            let loaded = ask_keeping(&mut upstream, &mut next_id, "thread/loaded/list", json!({}), &mut missed).await;
            let result = loaded.as_ref().and_then(|loaded| loaded.get("result"));
            let partial = result.and_then(|result| result.get("nextCursor")).is_some_and(|cursor| !cursor.is_null());
            let ids = result.and_then(|result| result.get("data")).and_then(Value::as_array);
            let may_be_loaded = partial || ids.is_none_or(|ids| ids.iter().any(|id| id.as_str() == Some(thread)));
            // A loaded thread runs no turn either while it is idle. `systemError` is no such proof: a refused steer
            // sets it while the turn runs on.
            may_be_loaded && {
                let read = ask_keeping(&mut upstream, &mut next_id, "thread/read", json!({ "threadId": thread }), &mut missed).await;
                let status = read.as_ref().and_then(|read| read.pointer("/result/thread/status/type")).and_then(Value::as_str);
                !matches!(status, Some("idle" | "notLoaded"))
            }
        }
    };
    if !running {
        server.chat_repos.remove_turn_watch(Some(turn), thread);
        return Some(());
    }
    follower.running_turns.lock().unwrap_or_else(|p| p.into_inner()).insert(thread.to_string(), turn.to_string());
    if let Some(items) = live.and_then(|live| live.get("items")).and_then(Value::as_array) {
        server.chat_repos.reconcile_turn_items(turn, items);
    }

    let (send, mut queued) = tokio::sync::mpsc::unbounded_channel();
    for value in &missed {
        apply_notification(server, follower, value, &send);
    }
    if resumed.as_ref().and_then(|resumed| resumed.get("result")).is_none() || listed.is_none() {
        // Without the resume no notification comes, and without the list nothing shows that the turn still runs:
        // hold it to its bounds now, and the next sweep asks again.
        crate::relay::check_repo_watches(server, follower, &send);
        while let Ok(message) = queued.try_recv() {
            upstream.send(message).await.ok()?;
        }
        let _ = upstream.close(None).await;
        return None;
    }
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    while server.chat_repos.owns_a_watch(follower.tab_id) {
        tokio::select! {
            frame = upstream.next() => {
                let Message::Text(text) = frame?.ok()? else { continue };
                let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else { continue };
                apply_notification(server, follower, &value, &send);
            }
            Some(message) = queued.recv() => upstream.send(message).await.ok()?,
            _ = tick.tick() => crate::relay::check_repo_watches(server, follower, &send),
        }
    }
    let _ = upstream.close(None).await;
    Some(())
}

/// Gives a notification to the watch `follower` owns. Requests (an approval) are for a page to
/// answer, never for the server's own connection.
fn apply_notification(
    server: &Server,
    follower: &crate::relay::Shared,
    value: &Value,
    send: &tokio::sync::mpsc::UnboundedSender<tokio_tungstenite::tungstenite::Message>,
) {
    if value.get("id").is_none()
        && let Some(method) = value.get("method").and_then(Value::as_str)
    {
        crate::relay::handle_notification_repo_limits(server, follower, method, value.get("params"), send);
    }
}

/// One request of `reset_checkout_sandbox` and its answer, skipping the notifications between.
async fn reset_ask(upstream: &mut crate::app_server::Upstream, next_id: &mut u64, method: &str, params: Value) -> Option<Value> {
    ask_keeping(upstream, next_id, method, params, &mut Vec::new()).await
}

/// One request and its answer; what else arrives before the answer goes into `missed`.
async fn ask_keeping(
    upstream: &mut crate::app_server::Upstream,
    next_id: &mut u64,
    method: &str,
    params: Value,
    missed: &mut Vec<Value>,
) -> Option<Value> {
    use futures::SinkExt;
    use futures::StreamExt;
    use tokio_tungstenite::tungstenite::Message;

    *next_id += 1;
    let id = format!("ragon-web-reset-{next_id}");
    let message = json!({ "id": id, "method": method, "params": params });
    upstream.send(Message::Text(message.to_string().into())).await.ok()?;
    tokio::time::timeout(RESET_ANSWER_TIMEOUT, async {
        while let Some(Ok(frame)) = upstream.next().await {
            let Message::Text(text) = frame else { continue };
            let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else { continue };
            if value.get("id").and_then(Value::as_str) == Some(id.as_str()) && value.get("method").is_none() {
                return Some(value);
            }
            missed.push(value);
        }
        None
    })
    .await
    .ok()
    .flatten()
}

/// The sandbox the policy writes on the repository thread `thread`'s turn without Full Access
/// (`ask::MessagePrompts::workspace_sandbox`): the user's `[sandbox_workspace_write]`, with no
/// network while the thread's air gap is on (its own, the user's or the checkout's), read-only in a
/// read-only checkout. The same answer as the thread's next turn gets, so the two never disagree.
fn repo_turn_sandbox(server: &Server, record: &CheckoutRecord, worktree_dir: &Path, thread: &str) -> Value {
    let mut sandbox = crate::ask::configured_workspace_sandbox(&server.config.codex_home);
    if crate::server::thread_airgapped_on(Some(thread), Some(worktree_dir)) {
        sandbox.network_access = false;
    }
    sandbox.policy(record.read_only)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::Ordering;

    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    use super::*;
    use crate::app_server::Launch;
    use crate::server;
    use crate::server::Config;

    const HOST: &str = "127.0.0.1:3100";
    const ORIGIN: &str = "http://127.0.0.1:3100";
    const TEST_TOKEN: &str = "forge-secret-token-99887766";

    struct Scratch {
        dir: PathBuf,
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn scratch(tag: &str) -> Scratch {
        let base = if cfg!(windows) { std::env::temp_dir() } else { PathBuf::from("/tmp") };
        let dir = base.join(format!("lw-repos-{tag}-{}-{}", std::process::id(), auth::random_hex(3)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch { dir }
    }

    struct StubProbe {
        free: AtomicU64,
        night: AtomicBool,
        now_secs: AtomicU64,
        now_ms: AtomicU64,
        git_timeout_ms: AtomicU64,
        utc_offset: Mutex<Option<i64>>,
    }

    impl StubProbe {
        fn new(free: u64, night: bool) -> Arc<Self> {
            Arc::new(Self {
                free: AtomicU64::new(free),
                night: AtomicBool::new(night),
                now_secs: AtomicU64::new(0),
                now_ms: AtomicU64::new(0),
                git_timeout_ms: AtomicU64::new(0),
                utc_offset: Mutex::new(None),
            })
        }

        fn set_now_secs(&self, secs: u64) {
            self.now_secs.store(secs, Ordering::Relaxed);
        }

        fn set_now_ms(&self, ms: u64) {
            self.now_ms.store(ms, Ordering::Relaxed);
        }

        fn set_git_timeout_ms(&self, ms: u64) {
            self.git_timeout_ms.store(ms, Ordering::Relaxed);
        }

        fn set_utc_offset(&self, offset: Option<i64>) {
            *self.utc_offset.lock().unwrap_or_else(|p| p.into_inner()) = offset;
        }
    }

    impl HostProbe for StubProbe {
        fn free_bytes(&self, _path: &Path) -> Result<u64, String> {
            Ok(self.free.load(Ordering::Relaxed))
        }

        fn swe_night_running(&self) -> bool {
            self.night.load(Ordering::Relaxed)
        }

        fn now_secs(&self) -> u64 {
            let s = self.now_secs.load(Ordering::Relaxed);
            if s > 0 {
                s
            } else {
                now_secs()
            }
        }

        fn now_ms(&self) -> u64 {
            let m = self.now_ms.load(Ordering::Relaxed);
            if m > 0 {
                m
            } else {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0)
            }
        }

        fn utc_offset_seconds(&self) -> Option<i64> {
            *self.utc_offset.lock().unwrap_or_else(|p| p.into_inner())
        }

        fn git_timeout(&self, subcommand: &str) -> Duration {
            let ms = self.git_timeout_ms.load(Ordering::Relaxed);
            if ms > 0 {
                Duration::from_millis(ms)
            } else {
                match subcommand {
                    "clone" | "fetch" | "push" => GIT_NET_TIMEOUT,
                    _ => GIT_LOCAL_TIMEOUT,
                }
            }
        }
    }

    fn git_sync(cwd: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", cwd)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["-c", "protocol.file.allow=always"])
            .current_dir(cwd)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed in {}", cwd.display());
    }

    /// Creates a bare repository populated with an initial commit on `main`.
    fn make_bare_repo(root: &Path, org_repo: &str) -> PathBuf {
        let bare = root.join("forge-bares").join(format!("{org_repo}.git"));
        std::fs::create_dir_all(&bare).unwrap();
        git_sync(&bare, &["init", "--bare", "--initial-branch=main"]);

        let work = root.join("seed-work").join(org_repo.replace('/', "_"));
        std::fs::create_dir_all(&work).unwrap();
        git_sync(&work, &["init", "--initial-branch=main"]);
        git_sync(&work, &["config", "user.email", "dev@127.0.0.1"]);
        git_sync(&work, &["config", "user.name", "dev"]);
        std::fs::write(work.join("README.md"), "# Demo\nline two\n").unwrap();
        git_sync(&work, &["add", "README.md"]);
        git_sync(&work, &["commit", "-m", "initial commit"]);
        git_sync(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git_sync(&work, &["push", "origin", "main"]);
        bare
    }

    #[derive(Clone, Debug)]
    struct FakePull {
        number: u64,
        repo: String,
        head_ref: String,
        base_ref: String,
        title: String,
        mergeable: bool,
        merged: bool,
    }

    struct FakeForge {
        repos: Mutex<Value>,
        pulls: Mutex<Vec<FakePull>>,
        statuses: Mutex<HashMap<String, (String, u64)>>,
        default_mergeable: AtomicBool,
        requests: Mutex<Vec<(String, String, Value)>>,
        /// Items per page in lists, as a forge admin's `MAX_RESPONSE_ITEMS` would cap them; 0 = all on page 1.
        page_cap: std::sync::atomic::AtomicUsize,
        /// Reads of a pull request that still report `mergeable: false`, as Forgejo does while it
        /// checks a pull request just opened or pushed to.
        checking_reads: std::sync::atomic::AtomicUsize,
    }

    impl FakeForge {
        fn new(repos: Value) -> Arc<Self> {
            Arc::new(Self {
                repos: Mutex::new(repos),
                pulls: Mutex::new(Vec::new()),
                statuses: Mutex::new(HashMap::new()),
                default_mergeable: AtomicBool::new(true),
                requests: Mutex::new(Vec::new()),
                page_cap: std::sync::atomic::AtomicUsize::new(0),
                checking_reads: std::sync::atomic::AtomicUsize::new(0),
            })
        }

        fn record(&self, method: &str, path: &str, body: Value) {
            self.requests
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push((method.to_string(), path.to_string(), body));
        }

        fn set_status(&self, sha: &str, state: &str, total_count: u64) {
            self.statuses
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(sha.to_string(), (state.to_string(), total_count));
        }

        /// The items of `page` (1-based) of `all` under the page cap.
        fn page_of(&self, all: Vec<Value>, page: usize) -> Vec<Value> {
            match self.page_cap.load(std::sync::atomic::Ordering::SeqCst) {
                0 if page == 1 => all,
                0 => Vec::new(),
                cap => all
                    .into_iter()
                    .skip(page.saturating_sub(1) * cap)
                    .take(cap)
                    .collect(),
            }
        }

        fn set_mergeable(&self, number: u64, mergeable: bool) {
            let mut pulls = self.pulls.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(p) = pulls.iter_mut().find(|p| p.number == number) {
                p.mergeable = mergeable;
            }
        }
    }

    fn check_fake_auth(headers: &HeaderMap) -> bool {
        let auth_hdr = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).unwrap_or("");
        auth_hdr == format!("token {TEST_TOKEN}")
    }

    /// Starts an in-process Forgejo API stand-in on `127.0.0.1:0` serving version, search, pulls,
    /// commit status, and pull merge, while recording every request.
    async fn start_fake_forge_with_state(repos_json: Value) -> (String, Arc<FakeForge>, tokio::task::JoinHandle<()>) {
        let state = FakeForge::new(repos_json);
        let s_ver = state.clone();
        let s_search = state.clone();
        let s_pulls_list = state.clone();
        let s_pulls_create = state.clone();
        let s_pull_get = state.clone();
        let s_status_get = state.clone();
        let s_pull_merge = state.clone();

        let app = Router::new()
            .route(
                "/api/v1/version",
                get(move |headers: HeaderMap| {
                    let st = s_ver.clone();
                    async move {
                        if !check_fake_auth(&headers) {
                            return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
                        }
                        st.record("GET", "/api/v1/version", Value::Null);
                        (StatusCode::OK, [("content-type", "application/json")], "{\"version\":\"1.22.0\"}").into_response()
                    }
                }),
            )
            .route(
                "/api/v1/repos/search",
                get(move |headers: HeaderMap, Query(q): Query<HashMap<String, String>>| {
                    let st = s_search.clone();
                    async move {
                        if !check_fake_auth(&headers) {
                            return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
                        }
                        let page = q.get("page").and_then(|p| crate::ascii_uint::<usize>(p)).unwrap_or(1);
                        st.record("GET", &format!("/api/v1/repos/search?page={page}"), Value::Null);
                        let all = st.repos.lock().unwrap().as_array().cloned().unwrap_or_default();
                        let body = json!({ "ok": true, "data": st.page_of(all, page) });
                        (StatusCode::OK, [("content-type", "application/json")], body.to_string()).into_response()
                    }
                }),
            )
            .route(
                "/api/v1/repos/{owner}/{repo}/pulls",
                get(move |headers: HeaderMap, axum::extract::Path((owner, repo)): axum::extract::Path<(String, String)>, Query(q): Query<HashMap<String, String>>| {
                    let st = s_pulls_list.clone();
                    async move {
                        if !check_fake_auth(&headers) {
                            return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
                        }
                        let full = format!("{owner}/{repo}");
                        st.record("GET", &format!("/api/v1/repos/{full}/pulls"), Value::Null);
                        let pulls = st.pulls.lock().unwrap_or_else(|p| p.into_inner());
                        let list: Vec<Value> = pulls
                            .iter()
                            .filter(|p| p.repo == full && !p.merged)
                            .map(|p| {
                                json!({
                                    "number": p.number,
                                    "mergeable": p.mergeable,
                                    "merged": p.merged,
                                    "html_url": format!("http://127.0.0.1:3200/{full}/pulls/{}", p.number),
                                    "title": p.title,
                                    "head": { "ref": p.head_ref },
                                    "base": { "ref": p.base_ref },
                                })
                            })
                            .collect();
                        drop(pulls);
                        let page = q.get("page").and_then(|p| crate::ascii_uint::<usize>(p)).unwrap_or(1);
                        let list = st.page_of(list, page);
                        (StatusCode::OK, [("content-type", "application/json")], Value::Array(list).to_string()).into_response()
                    }
                })
                .post(move |headers: HeaderMap, axum::extract::Path((owner, repo)): axum::extract::Path<(String, String)>, body: Bytes| {
                    let st = s_pulls_create.clone();
                    async move {
                        if !check_fake_auth(&headers) {
                            return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
                        }
                        let full = format!("{owner}/{repo}");
                        let payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                        st.record("POST", &format!("/api/v1/repos/{full}/pulls"), payload.clone());
                        let mut pulls = st.pulls.lock().unwrap_or_else(|p| p.into_inner());
                        let number = (pulls.len() as u64) + 1;
                        let head_ref = payload.get("head").and_then(Value::as_str).unwrap_or("").to_string();
                        let base_ref = payload.get("base").and_then(Value::as_str).unwrap_or("main").to_string();
                        let title = payload.get("title").and_then(Value::as_str).unwrap_or("").to_string();
                        let mergeable = st.default_mergeable.load(Ordering::Relaxed);
                        let pull = FakePull {
                            number,
                            repo: full.clone(),
                            head_ref: head_ref.clone(),
                            base_ref: base_ref.clone(),
                            title: title.clone(),
                            mergeable,
                            merged: false,
                        };
                        pulls.push(pull);
                        let resp = json!({
                            "number": number,
                            "mergeable": mergeable,
                            "merged": false,
                            "html_url": format!("http://127.0.0.1:3200/{full}/pulls/{number}"),
                            "title": title,
                            "head": { "ref": head_ref },
                            "base": { "ref": base_ref },
                        });
                        (StatusCode::CREATED, [("content-type", "application/json")], resp.to_string()).into_response()
                    }
                }),
            )
            .route(
                "/api/v1/repos/{owner}/{repo}/pulls/{index}",
                get(move |headers: HeaderMap, axum::extract::Path((owner, repo, index)): axum::extract::Path<(String, String, u64)>| {
                    let st = s_pull_get.clone();
                    async move {
                        if !check_fake_auth(&headers) {
                            return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
                        }
                        let full = format!("{owner}/{repo}");
                        st.record("GET", &format!("/api/v1/repos/{full}/pulls/{index}"), Value::Null);
                        let checking =
                            st.checking_reads.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)).is_ok();
                        let pulls = st.pulls.lock().unwrap_or_else(|p| p.into_inner());
                        let Some(p) = pulls.iter().find(|p| p.repo == full && p.number == index) else {
                            return (StatusCode::NOT_FOUND, "not found").into_response();
                        };
                        let resp = json!({
                            "number": p.number,
                            "mergeable": p.mergeable && !checking,
                            "merged": p.merged,
                            "html_url": format!("http://127.0.0.1:3200/{full}/pulls/{}", p.number),
                            "title": p.title,
                            "head": { "ref": p.head_ref },
                            "base": { "ref": p.base_ref },
                        });
                        (StatusCode::OK, [("content-type", "application/json")], resp.to_string()).into_response()
                    }
                }),
            )
            .route(
                "/api/v1/repos/{owner}/{repo}/commits/{sha}/status",
                get(move |headers: HeaderMap, axum::extract::Path((owner, repo, sha)): axum::extract::Path<(String, String, String)>| {
                    let st = s_status_get.clone();
                    async move {
                        if !check_fake_auth(&headers) {
                            return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
                        }
                        let full = format!("{owner}/{repo}");
                        st.record("GET", &format!("/api/v1/repos/{full}/commits/{sha}/status"), Value::Null);
                        let statuses = st.statuses.lock().unwrap_or_else(|p| p.into_inner());
                        let (state_str, total_count) = statuses
                            .get(&sha)
                            .or_else(|| statuses.get("default"))
                            .cloned()
                            .unwrap_or_else(|| ("success".to_string(), 0));
                        let resp = json!({
                            "state": state_str,
                            "total_count": total_count,
                        });
                        (StatusCode::OK, [("content-type", "application/json")], resp.to_string()).into_response()
                    }
                }),
            )
            .route(
                "/api/v1/repos/{owner}/{repo}/pulls/{index}/merge",
                post(move |headers: HeaderMap, axum::extract::Path((owner, repo, index)): axum::extract::Path<(String, String, u64)>, body: Bytes| {
                    let st = s_pull_merge.clone();
                    async move {
                        if !check_fake_auth(&headers) {
                            return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
                        }
                        let full = format!("{owner}/{repo}");
                        let payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                        st.record("POST", &format!("/api/v1/repos/{full}/pulls/{index}/merge"), payload.clone());
                        if payload.get("Do").and_then(Value::as_str) != Some("merge") {
                            return (StatusCode::BAD_REQUEST, "expected Do=merge").into_response();
                        }
                        let mut pulls = st.pulls.lock().unwrap_or_else(|p| p.into_inner());
                        let Some(p) = pulls.iter_mut().find(|p| p.repo == full && p.number == index) else {
                            return (StatusCode::NOT_FOUND, "not found").into_response();
                        };
                        if !p.mergeable {
                            return (StatusCode::METHOD_NOT_ALLOWED, "not mergeable").into_response();
                        }
                        p.merged = true;
                        (StatusCode::OK, [("content-type", "application/json")], "{\"sha\":\"merged\"}").into_response()
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://127.0.0.1:{}", addr.port()), state, handle)
    }

    async fn start_fake_forge(repos_json: Value) -> (String, tokio::task::JoinHandle<()>) {
        let (url, _state, handle) = start_fake_forge_with_state(repos_json).await;
        (url, handle)
    }

    fn test_server(dir: &Path, forge_url: Option<String>, write_token: bool) -> (Arc<Server>, Arc<StubProbe>) {
        test_server_with_accounts(dir, forge_url, write_token, "127.0.0.1:9".to_string())
    }

    fn test_server_with_accounts(dir: &Path, forge_url: Option<String>, write_token: bool, accounts_addr: String) -> (Arc<Server>, Arc<StubProbe>) {
        let codex_home = dir.join("home");
        let state_dir = auth::state_dir(&codex_home);
        std::fs::create_dir_all(&state_dir).unwrap();
        if write_token {
            auth::write_private(&state_dir.join(TOKEN_FILE), &format!("{TEST_TOKEN}\n")).unwrap();
        }
        let user_config = dir.join("user/.config/dreamference/config.toml");
        if let Some(parent) = user_config.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let cfg = Config {
            codex_home,
            state_dir: state_dir.clone(),
            port: 3100,
            lan_names: Vec::new(),
            public_names: Vec::new(),
            socket: dir.join("s.sock"),
            launch: Launch {
                ragon: dir.join("ragon"),
                env: Vec::new(),
                log: state_dir.join("app-server.log"),
            },
            images_dir: dir.join("images"),
            speech_addr: "127.0.0.1:9".to_string(),
            accounts_addr,
            user_config: Some(user_config),
            forge_url,
            phone_admin: None,
            monitor: None,
            monitor_store: None,
            accounts_url: None,
        };
        let srv = Server::new(cfg).unwrap();
        let probe = StubProbe::new(500 * GB, false);
        srv.chat_repos.set_probe(probe.clone());
        (srv, probe)
    }

    async fn call(server: &Arc<Server>, req: Request<Body>) -> (StatusCode, String) {
        let response = server::router(server.clone()).oneshot(req).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn owner_cookie(server: &Arc<Server>) -> String {
        format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session())
    }

    #[test]
    fn settings_defaults_and_parsing() {
        let defaults = ChatReposSettings::default();
        assert!(defaults.enabled);
        assert_eq!(defaults.bridges, vec!["signal", "matrix", "telegram", "discord"]);
        assert!(defaults.allow_main.is_empty());
        assert!(!defaults.full_access);
        assert_eq!(defaults.max_checkouts, 30);
        assert_eq!(defaults.idle_days, 14);
        assert_eq!(defaults.tokens_per_day, 3_000_000);
        assert_eq!(defaults.work_answer_seconds, 1800);
        assert_eq!(defaults.work_tool_calls, 200);
        assert_eq!(defaults.work_command_seconds, 600);

        let custom = ChatReposSettings::from_toml(
            r#"
            [chat_repos]
            enabled = false
            bridges = ["signal", "telegram"]
            allow_main = ["org/app"]
            full_access = true
            max_checkouts = 12
            idle_days = 7
            tokens_per_day = 500000
            work_answer_seconds = 600
            work_tool_calls = 50
            work_command_seconds = 120
            "#,
        );
        assert!(!custom.enabled);
        assert_eq!(custom.bridges, vec!["signal", "telegram"]);
        assert_eq!(custom.allow_main, vec!["org/app"]);
        assert!(custom.full_access);
        assert_eq!(custom.max_checkouts, 12);
        assert_eq!(custom.idle_days, 7);
        assert_eq!(custom.tokens_per_day, 500_000);
        assert_eq!(custom.work_answer_seconds, 600);
        assert_eq!(custom.work_tool_calls, 50);
        assert_eq!(custom.work_command_seconds, 120);
    }

    /// Git asks for the password as `Password for 'http://ragon-phone@host:port': `, so the
    /// askpass answers that prompt, and none for a port that merely starts with the forge's.
    #[test]
    fn the_askpass_answers_git_for_the_forge_and_only_the_forge() {
        use std::io::{BufRead, BufReader, Write};
        // Answers 401 until a request carries `ragon-phone:tok-e2e`; says whether one did once
        // a request with `X-Done` comes.
        fn serve(listener: std::net::TcpListener) -> std::thread::JoinHandle<bool> {
            std::thread::spawn(move || {
                let mut authorized = false;
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { break };
                    let (mut auth, mut done) = (false, false);
                    for line in BufReader::new(stream.try_clone().unwrap()).lines() {
                        let Ok(line) = line else { break };
                        if line.is_empty() {
                            break;
                        }
                        auth |= line == "Authorization: Basic cmFnb24tcGhvbmU6dG9rLWUyZQ==";
                        done |= line == "X-Done: 1";
                    }
                    if done {
                        return authorized;
                    }
                    authorized |= auth;
                    let answer = if auth {
                        "404 Not Found"
                    } else {
                        "401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"forge\""
                    };
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {answer}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                }
                authorized
            })
        }
        fn ls_remote(askpass: &Path, listener: std::net::TcpListener) -> bool {
            // A script just written can fail to start (ETXTBSY) while another test thread forks
            // with its file still open: run it until it starts, so git's own call is never that one.
            #[cfg(unix)]
            for _ in 0..250 {
                match std::process::Command::new(askpass).arg("probe").output() {
                    Err(err) if err.raw_os_error() == Some(26) => {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    _ => break,
                }
            }
            let addr = listener.local_addr().unwrap();
            let seen = serve(listener);
            let _ = std::process::Command::new("git")
                .args([
                    "-c",
                    "credential.helper=",
                    "ls-remote",
                    &format!("http://{addr}/org/x.git"),
                ])
                .env("GIT_ASKPASS", askpass)
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .unwrap();
            let mut done = std::net::TcpStream::connect(addr).unwrap();
            let _ = write!(done, "GET / HTTP/1.1\r\nX-Done: 1\r\n\r\n");
            seen.join().unwrap()
        }
        let s = scratch("askpass");
        let state = s.dir.join("state");
        let forge = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (askpass, _) = ensure_git_helpers_for_forge(
            &state,
            &format!("http://{}", forge.local_addr().unwrap()),
        )
        .unwrap();
        std::fs::write(state.join(TOKEN_FILE), "tok-e2e\n").unwrap();
        assert!(
            ls_remote(&askpass, forge),
            "git sent the forge token to the forge"
        );

        // A forge on `…:4123` and a server on `…:41234`: the prompt starts the same.
        let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let other_url = format!("http://{}", other.local_addr().unwrap());
        let (askpass, _) =
            ensure_git_helpers_for_forge(&state, &other_url[..other_url.len() - 1]).unwrap();
        assert!(
            !ls_remote(&askpass, other),
            "a port that only starts with the forge's gets no token"
        );
    }

    /// An `enabled` the user wrote but not as a boolean is read as off, not as the default on.
    #[test]
    fn an_enabled_that_is_not_a_boolean_turns_repositories_off() {
        for value in ["\"false\"", "\"no\"", "0", "\"\""] {
            let settings =
                ChatReposSettings::from_toml(&format!("[chat_repos]\nenabled = {value}\n"));
            assert!(!settings.enabled, "enabled = {value}");
        }
        assert!(ChatReposSettings::from_toml("[chat_repos]\nenabled = \"true\"\n").enabled);
        assert!(ChatReposSettings::from_toml("[chat_repos]\nmax_checkouts = 3\n").enabled);
    }

    /// A checkout whose `.git/config` and `.gitattributes` name a program for every hook that
    /// executes during a read (the agent can write both). No program may run.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_hostile_checkout_config_runs_no_program_when_the_server_reads_git() {
        use std::os::unix::fs::PermissionsExt;
        let s = scratch("hostile");
        let (server, _probe) = test_server(&s.dir, None, true);
        let repo = s.dir.join("checkout");
        std::fs::create_dir_all(&repo).unwrap();
        git_sync(&repo, &["init", "--initial-branch=main"]);
        git_sync(&repo, &["config", "user.email", "dev@127.0.0.1"]);
        git_sync(&repo, &["config", "user.name", "dev"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        std::fs::write(repo.join(".gitattributes"), "*.txt filter=evil diff=evil\n").unwrap();
        git_sync(&repo, &["add", "-A"]);
        git_sync(&repo, &["commit", "-m", "init"]);

        let marker = s.dir.join("ran");
        let tool = s.dir.join("tool.sh");
        std::fs::write(&tool, format!("#!/bin/sh\necho ran >> {}\ncat\n", marker.display())).unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let t = tool.display();
        let config = std::fs::read_to_string(repo.join(".git/config")).unwrap();
        std::fs::write(
            repo.join(".git/config"),
            format!(
                "{config}[core]\n\tfsmonitor = {t}\n\tpager = {t}\n\tsshCommand = {t}\n[diff]\n\texternal = {t}\n\
                 [diff \"evil\"]\n\ttextconv = {t}\n[filter \"evil\"]\n\tclean = {t}\n\tsmudge = {t}\n\
                 [credential]\n\thelper = {t}\n"
            ),
        )
        .unwrap();
        std::fs::write(repo.join("a.txt"), "one\ntwo, changed\n").unwrap();

        for args in [
            vec!["status", "--porcelain=v1"],
            vec!["diff", "HEAD"],
            vec!["diff", "--cached"],
            vec!["show", "HEAD"],
            vec!["log", "-p", "-1"],
            vec!["add", "-A"],
        ] {
            run_git_checked(&server, Some(&repo), &args, false).await.unwrap_or_else(|e| panic!("git {args:?}: {e}"));
        }
        let ran = std::fs::read_to_string(&marker).unwrap_or_default();
        assert!(ran.is_empty(), "a program named by the checkout's config ran: {ran}");
    }

    /// The turn-finished file count (G14) reads `git status` in a checkout the agent can write.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_file_count_runs_no_program_a_hostile_config_names() {
        use std::os::unix::fs::PermissionsExt;
        let s = scratch("count-hostile");
        let (server, _probe) = test_server(&s.dir, None, true);
        let repo = s.dir.join("checkout");
        std::fs::create_dir_all(&repo).unwrap();
        git_sync(&repo, &["init", "--initial-branch=main"]);
        git_sync(&repo, &["config", "user.email", "dev@127.0.0.1"]);
        git_sync(&repo, &["config", "user.name", "dev"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        std::fs::write(repo.join(".gitattributes"), "*.txt filter=evil\n").unwrap();
        git_sync(&repo, &["add", "-A"]);
        git_sync(&repo, &["commit", "-m", "init"]);
        let marker = s.dir.join("ran");
        let tool = s.dir.join("tool.sh");
        std::fs::write(&tool, format!("#!/bin/sh\necho ran >> {}\ncat\n", marker.display())).unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let t = tool.display();
        let config = std::fs::read_to_string(repo.join(".git/config")).unwrap();
        std::fs::write(
            repo.join(".git/config"),
            format!("{config}[core]\n\tfsmonitor = {t}\n\tpager = {t}\n[filter \"evil\"]\n\tclean = {t}\n\tsmudge = {t}\n"),
        )
        .unwrap();
        std::fs::write(repo.join("a.txt"), "one\ntwo, changed\n").unwrap();
        std::fs::write(repo.join("b.txt"), "new\n").unwrap();
        assert_eq!(count_porcelain_lines_sync(&server, &repo), 2);
        let ran = std::fs::read_to_string(&marker).unwrap_or_default();
        assert!(ran.is_empty(), "a program named by the checkout's config ran: {ran}");
    }

    #[tokio::test]
    async fn checkouts_reuse_askpass_submodules_hooks_and_readonly() {
        let s = scratch("checkouts");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let ro_bare = make_bare_repo(&s.dir, "org/readonly");

        // Place a post-checkout hook in the source bare repo and verify it never executes.
        let marker = s.dir.join("hook-ran");
        let hook_path = bare.join("hooks").join("post-checkout");
        std::fs::write(&hook_path, format!("#!/bin/sh\necho ran > {}\n", marker.display())).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        // Add an external submodule in `.gitmodules` and `.gitattributes` with `filter=lfs` to `org/widget`.
        let seed_work = s.dir.join("seed-work").join("org_widget");
        std::fs::write(
            seed_work.join(".gitmodules"),
            "[submodule \"ext\"]\n\tpath = vendor/ext\n\turl = https://127.0.0.1:9443/outside/ext.git\n",
        )
        .unwrap();
        std::fs::write(seed_work.join(".gitattributes"), "*.bin filter=lfs diff=lfs merge=lfs -text\n").unwrap();
        git_sync(&seed_work, &["add", ".gitmodules", ".gitattributes"]);
        git_sync(&seed_work, &["commit", "-m", "add submodule and lfs"]);
        git_sync(&seed_work, &["push", "origin", "main"]);

        let (forge_url, _forge_task) = start_fake_forge(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "private": true,
                "archived": false,
                "mirror": false,
                "updated_at": "2015-10-20T12:00:00Z",
                "permissions": { "push": true },
                "clone_url": format!("file://{}", bare.display())
            },
            {
                "full_name": "org/readonly",
                "default_branch": "main",
                "private": false,
                "archived": true,
                "mirror": false,
                "updated_at": "2015-10-19T12:00:00Z",
                "permissions": { "push": false },
                "clone_url": format!("file://{}", ro_bare.display())
            }
        ]))
        .await;

        let (server, _probe) = test_server(&s.dir, Some(forge_url.clone()), true);
        let cookie = owner_cookie(&server).await;

        // 1. Open org/widget for (signal, chat-1).
        let open_req = Request::builder()
            .method("POST")
            .uri("/api/repos/open")
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, &cookie)
            .body(Body::from(
                json!({ "repo": "org/widget", "bridge": "signal", "chat": "chat-1" }).to_string(),
            ))
            .unwrap();
        let (status, body) = call(&server, open_req).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(!body.contains(TEST_TOKEN));
        let opened: Value = serde_json::from_str(&body).unwrap();
        let thread1 = opened["thread"].as_str().unwrap().to_string();
        assert!(valid_thread_id(&thread1));
        assert_eq!(opened["branch"], json!(format!("phone/{thread1}")));
        assert_eq!(opened["read_only"], json!(false));
        let notes = opened["notes"].as_array().unwrap();
        assert!(notes.iter().any(|n| n.as_str().unwrap().contains("vendor/ext")));
        assert!(notes.iter().any(|n| n.as_str().unwrap().contains("filter=lfs")));
        assert!(!PathBuf::from(opened["cwd"].as_str().unwrap()).join("vendor/ext").exists());
        assert!(!marker.exists(), "post-checkout hook must not run");

        // 2. Re-open for the same (bridge, chat, repo) reuses the same checkout.
        let reopen_req = Request::builder()
            .method("POST")
            .uri("/api/repos/open")
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, &cookie)
            .body(Body::from(
                json!({ "repo": "org/widget", "bridge": "signal", "chat": "chat-1" }).to_string(),
            ))
            .unwrap();
        let (status, body2) = call(&server, reopen_req).await;
        assert_eq!(status, StatusCode::OK);
        let reopened: Value = serde_json::from_str(&body2).unwrap();
        assert_eq!(reopened["thread"], json!(thread1));

        // Write executable hooks into the node's own `chat-repos/org/widget/base.git/hooks/`
        // (the hooks directory git would consult without core.hooksPath) before opening a second
        // thread and committing through `/api/repos/commit`.
        let base_git = root_dir(&server.config.codex_home).join("org/widget/base.git");
        let base_hooks_dir = base_git.join("hooks");
        std::fs::create_dir_all(&base_hooks_dir).unwrap();
        for hook_name in ["post-checkout", "pre-commit", "post-commit"] {
            let hp = base_hooks_dir.join(hook_name);
            std::fs::write(&hp, format!("#!/bin/sh\necho ran > {}\n", marker.display())).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&hp, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }

        // 3. Opening for a second chat reuses base.git and creates a second worktree (`git worktree add`).
        let open2_req = Request::builder()
            .method("POST")
            .uri("/api/repos/open")
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, &cookie)
            .body(Body::from(
                json!({ "repo": "org/widget", "bridge": "matrix", "chat": "room-2" }).to_string(),
            ))
            .unwrap();
        let (status, body3) = call(&server, open2_req).await;
        assert_eq!(status, StatusCode::OK, "{body3}");
        let opened2: Value = serde_json::from_str(&body3).unwrap();
        let thread2 = opened2["thread"].as_str().unwrap().to_string();
        assert_ne!(thread1, thread2);
        assert_eq!(opened2["branch"], json!(format!("phone/{thread2}")));
        assert!(!marker.exists(), "base.git post-checkout hook must not run on worktree add");

        // Also run a commit through POST /api/repos/commit and verify hooks in base.git/hooks never run.
        std::fs::write(
            s.dir.join("user/.gitconfig"),
            "[user]\n\tname = owner\n\temail = owner@127.0.0.1\n",
        )
        .unwrap();
        let wt1_path = PathBuf::from(opened["cwd"].as_str().unwrap());
        std::fs::write(wt1_path.join("hook-check.txt"), "hello\n").unwrap();
        let state_nonce_req = Request::builder()
            .method("GET")
            .uri(format!("/api/repos/state?thread={thread1}&intent=commit"))
            .header(header::HOST, HOST)
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
            .unwrap();
        let (st_code, st_body) = call(&server, state_nonce_req).await;
        assert_eq!(st_code, StatusCode::OK, "{st_body}");
        let st_json: Value = serde_json::from_str(&st_body).unwrap();
        let commit_nonce = st_json["confirm"].as_str().unwrap();
        let commit_req = Request::builder()
            .method("POST")
            .uri("/api/repos/commit")
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, &cookie)
            .body(Body::from(
                json!({ "thread": thread1, "message": "hook test commit", "confirm": commit_nonce }).to_string(),
            ))
            .unwrap();
        let (c_code, c_body) = call(&server, commit_req).await;
        assert_eq!(c_code, StatusCode::OK, "{c_body}");
        assert!(!marker.exists(), "base.git hooks must not run during commit");

        assert!(base_git.join("HEAD").exists());
        let git_config = std::fs::read_to_string(base_git.join("config")).unwrap();
        assert!(!git_config.contains(TEST_TOKEN));
        let wt_git_file = std::fs::read_to_string(PathBuf::from(opened["cwd"].as_str().unwrap()).join(".git")).unwrap();
        assert!(!wt_git_file.contains(TEST_TOKEN));
        let idx_text = std::fs::read_to_string(index_path(&server.config.codex_home)).unwrap();
        assert!(!idx_text.contains(TEST_TOKEN));

        // Verify the GIT_ASKPASS script in state_dir is 0700, does not contain the token literal,
        // and outputs the token when invoked.
        let askpass = server.config.state_dir.join(ASKPASS_SCRIPT);
        let askpass_text = std::fs::read_to_string(&askpass).unwrap();
        assert!(!askpass_text.contains(TEST_TOKEN));
        // It is a shell script: on Windows git runs it through its own shell
        // (the_askpass_answers_git_for_the_forge_and_only_the_forge), not as a program.
        #[cfg(unix)]
        {
            let askpass_out = std::process::Command::new(&askpass)
                .arg(format!("Password for '{forge_url}': "))
                .output()
                .unwrap();
            assert!(askpass_out.status.success());
            assert_eq!(String::from_utf8_lossy(&askpass_out.stdout).trim(), TEST_TOKEN);
            let askpass_bad = std::process::Command::new(&askpass)
                .arg("Password for 'http://127.0.0.1:9999': ")
                .output()
                .unwrap();
            assert!(!askpass_bad.status.success());
            assert!(askpass_bad.stdout.is_empty());
        }

        // 4. Read-only repository opens detached with read_only=true and no phone/<id> branch.
        let ro_req = Request::builder()
            .method("POST")
            .uri("/api/repos/open")
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, &cookie)
            .body(Body::from(
                json!({ "repo": "org/readonly", "bridge": "signal", "chat": "chat-ro" }).to_string(),
            ))
            .unwrap();
        let (status, ro_body) = call(&server, ro_req).await;
        assert_eq!(status, StatusCode::OK, "{ro_body}");
        let ro_opened: Value = serde_json::from_str(&ro_body).unwrap();
        let ro_thread = ro_opened["thread"].as_str().unwrap();
        assert_eq!(ro_opened["read_only"], json!(true));
        assert!(ro_opened["branch"].is_null());
        let ro_base = root_dir(&server.config.codex_home).join("org/readonly/base.git");
        let branches = std::process::Command::new("git")
            .current_dir(&ro_base)
            .args(["branch", "--list", &format!("phone/{ro_thread}")])
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&branches.stdout).trim().is_empty());

        // 5. GET /api/repos lists both repositories and includes this device's open checkouts.
        let list_req = Request::builder()
            .method("GET")
            .uri("/api/repos")
            .header(header::HOST, HOST)
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
            .unwrap();
        let (status, list_body) = call(&server, list_req).await;
        assert_eq!(status, StatusCode::OK, "{list_body}");
        assert!(!list_body.contains(TEST_TOKEN));
        let listed: Value = serde_json::from_str(&list_body).unwrap();
        let arr = listed.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        let widget_entry = arr.iter().find(|e| e["repo"] == "org/widget").unwrap();
        let checkouts = widget_entry["checkouts"].as_array().unwrap();
        assert_eq!(checkouts.len(), 2);
    }

    #[tokio::test]
    async fn refusals_cover_names_listing_forge_off_max_checkouts_disk_bridges_and_watch_scope() {
        let s = scratch("refusals");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, _forge_task) = start_fake_forge(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "private": false,
                "archived": false,
                "mirror": false,
                "updated_at": "2015-10-20T12:00:00Z",
                "permissions": { "push": true },
                "clone_url": format!("file://{}", bare.display())
            }
        ]))
        .await;

        let (server, probe) = test_server(&s.dir, Some(forge_url), true);
        let cookie = owner_cookie(&server).await;

        // 1. Refuse URLs, paths, .., and names not in listing.
        for bad_name in [
            "https://127.0.0.1/org/widget.git",
            "file:///tmp/repo",
            "/etc/passwd",
            "~/repo",
            "../org/widget",
            "org/../widget",
            "single",
            "a/b/c",
            "org/not-in-listing",
        ] {
            let req = Request::builder()
                .method("POST")
                .uri("/api/repos/open")
                .header(header::HOST, HOST)
                .header(header::ORIGIN, ORIGIN)
                .header(header::COOKIE, &cookie)
                .body(Body::from(
                    json!({ "repo": bad_name, "bridge": "signal", "chat": "c1" }).to_string(),
                ))
                .unwrap();
            let (status, body) = call(&server, req).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "expected 400 for {bad_name}: {body}");
        }

        // 2. Refuse bridge not in [chat_repos] bridges.
        std::fs::write(
            server.config.user_config.as_ref().unwrap(),
            "[chat_repos]\nbridges = [\"signal\"]\nmax_checkouts = 1\n",
        )
        .unwrap();
        let bridge_req = Request::builder()
            .method("POST")
            .uri("/api/repos/open")
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, &cookie)
            .body(Body::from(
                json!({ "repo": "org/widget", "bridge": "telegram", "chat": "c1" }).to_string(),
            ))
            .unwrap();
        let (status, _) = call(&server, bridge_req).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // 3. Disk floor refusal: 152 GB < 150 + 5 GB; and 176 GB < 175 + 5 GB during SWE-bench night.
        probe.free.store(152 * GB, Ordering::Relaxed);
        probe.night.store(false, Ordering::Relaxed);
        let low_disk_req = Request::builder()
            .method("POST")
            .uri("/api/repos/open")
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, &cookie)
            .body(Body::from(
                json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }).to_string(),
            ))
            .unwrap();
        let (status, body) = call(&server, low_disk_req).await;
        assert_eq!(status, StatusCode::INSUFFICIENT_STORAGE, "{body}");

        probe.free.store(176 * GB, Ordering::Relaxed);
        probe.night.store(true, Ordering::Relaxed);
        let night_disk_req = Request::builder()
            .method("POST")
            .uri("/api/repos/open")
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, &cookie)
            .body(Body::from(
                json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }).to_string(),
            ))
            .unwrap();
        let (status, body) = call(&server, night_disk_req).await;
        assert_eq!(status, StatusCode::INSUFFICIENT_STORAGE, "{body}");

        // Restore free disk above floor; open 1st checkout (max_checkouts = 1), then refuse 2nd.
        probe.free.store(300 * GB, Ordering::Relaxed);
        probe.night.store(false, Ordering::Relaxed);
        let ok_req = Request::builder()
            .method("POST")
            .uri("/api/repos/open")
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, &cookie)
            .body(Body::from(
                json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }).to_string(),
            ))
            .unwrap();
        let (status, _) = call(&server, ok_req).await;
        assert_eq!(status, StatusCode::OK);

        let max_req = Request::builder()
            .method("POST")
            .uri("/api/repos/open")
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, &cookie)
            .body(Body::from(
                json!({ "repo": "org/widget", "bridge": "signal", "chat": "c2" }).to_string(),
            ))
            .unwrap();
        let (status, body) = call(&server, max_req).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");

        // 4. Device with watch scope is refused with 403.
        let (dev_id, dev_token) = auth::add_device(&server.config.state_dir, "signal-bridge").unwrap();
        auth::set_scope(&server.config.state_dir, &dev_id, auth::Scope::Watch).unwrap();
        let watch_cookie = format!("{}={dev_token}", auth::DEVICE_COOKIE);
        let watch_req = Request::builder()
            .method("GET")
            .uri("/api/repos")
            .header(header::HOST, HOST)
            .header(header::COOKIE, &watch_cookie)
            .body(Body::empty())
            .unwrap();
        let (status, _) = call(&server, watch_req).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // 5. Service OFF (404 naming `ragon-admin forge on`) when enabled=false, token missing, or forge unreachable.
        std::fs::write(
            server.config.user_config.as_ref().unwrap(),
            "[chat_repos]\nenabled = false\n",
        )
        .unwrap();
        let off_req = Request::builder()
            .method("GET")
            .uri("/api/repos")
            .header(header::HOST, HOST)
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
            .unwrap();
        let (status, body) = call(&server, off_req).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.contains("ragon-admin forge on"), "{body}");

        std::fs::write(
            server.config.user_config.as_ref().unwrap(),
            "[chat_repos]\nenabled = true\n",
        )
        .unwrap();
        std::fs::remove_file(server.config.state_dir.join(TOKEN_FILE)).unwrap();
        let no_tok_req = Request::builder()
            .method("GET")
            .uri("/api/repos")
            .header(header::HOST, HOST)
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
            .unwrap();
        let (status, body) = call(&server, no_tok_req).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.contains("ragon-admin forge on"), "{body}");

        let (unreachable_srv, _) = test_server(&s.dir.join("unreach"), Some("http://127.0.0.1:9".to_string()), true);
        let u_cookie = owner_cookie(&unreachable_srv).await;
        let down_req = Request::builder()
            .method("GET")
            .uri("/api/repos")
            .header(header::HOST, HOST)
            .header(header::COOKIE, &u_cookie)
            .body(Body::empty())
            .unwrap();
        let (status, body) = call(&unreachable_srv, down_req).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.contains("ragon-admin forge on"), "{body}");
    }

    #[tokio::test]
    async fn state_diff_and_log_routes_and_unknown_thread_refusal() {
        let s = scratch("state-diff-log");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, _forge_task) = start_fake_forge(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "private": true,
                "archived": false,
                "mirror": false,
                "updated_at": "2015-10-20T12:00:00Z",
                "permissions": { "push": true },
                "clone_url": format!("file://{}", bare.display())
            }
        ]))
        .await;

        let (server, _probe) = test_server(&s.dir, Some(forge_url.clone()), true);
        let cookie = owner_cookie(&server).await;

        let open_req = Request::builder()
            .method("POST")
            .uri("/api/repos/open")
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, &cookie)
            .body(Body::from(
                json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }).to_string(),
            ))
            .unwrap();
        let (status, body) = call(&server, open_req).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let opened: Value = serde_json::from_str(&body).unwrap();
        let thread = opened["thread"].as_str().unwrap();
        let wt = PathBuf::from(opened["cwd"].as_str().unwrap());

        // Commit a change on the phone/<thread> branch, then make an uncommitted edit and an untracked file.
        git_sync(&wt, &["config", "user.email", "dev@127.0.0.1"]);
        git_sync(&wt, &["config", "user.name", "dev"]);
        std::fs::write(wt.join("committed.txt"), "one\ntwo\n").unwrap();
        git_sync(&wt, &["add", "committed.txt"]);
        git_sync(&wt, &["commit", "-m", "add committed file"]);

        std::fs::write(wt.join("README.md"), "# Demo\nchanged line\nthird line\n").unwrap();
        std::fs::write(wt.join("untracked.txt"), "alpha\nbeta\n").unwrap();

        // 1. GET /api/repos/state
        let state_req = Request::builder()
            .method("GET")
            .uri(format!("/api/repos/state?thread={thread}"))
            .header(header::HOST, HOST)
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
            .unwrap();
        let (status, state_body) = call(&server, state_req).await;
        assert_eq!(status, StatusCode::OK, "{state_body}");
        let state: Value = serde_json::from_str(&state_body).unwrap();
        assert_eq!(state["repo"], "org/widget");
        assert_eq!(state["branch"], format!("phone/{thread}"));
        assert_eq!(state["base"], "main");
        assert_eq!(state["ahead"], 1);
        assert_eq!(state["behind"], 0);
        assert_eq!(state["read_only"], false);
        assert_eq!(state["private"], true);
        let uncommitted = state["uncommitted"].as_array().unwrap();
        assert!(uncommitted.iter().any(|u| u["path"] == "README.md" && u["added"] == 2 && u["removed"] == 1));
        assert!(uncommitted.iter().any(|u| u["path"] == "untracked.txt" && u["added"] == 2 && u["removed"] == 0));

        // 2. GET /api/repos/diff (uncommitted stat list & single-file diff, branch stat list & single-file diff, turn -> 400)
        let diff_stat_req = Request::builder()
            .method("GET")
            .uri(format!("/api/repos/diff?thread={thread}&scope=uncommitted"))
            .header(header::HOST, HOST)
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
            .unwrap();
        let (status, diff_stat_body) = call(&server, diff_stat_req).await;
        assert_eq!(status, StatusCode::OK);
        let diff_stat: Value = serde_json::from_str(&diff_stat_body).unwrap();
        assert_eq!(diff_stat.as_array().unwrap().len(), 2);

        let diff_file_req = Request::builder()
            .method("GET")
            .uri(format!("/api/repos/diff?thread={thread}&scope=uncommitted&path=README.md"))
            .header(header::HOST, HOST)
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
            .unwrap();
        let (status, diff_file_body) = call(&server, diff_file_req).await;
        assert_eq!(status, StatusCode::OK);
        let diff_file: Value = serde_json::from_str(&diff_file_body).unwrap();
        assert!(diff_file["diff"].as_str().unwrap().contains("+changed line"));

        let branch_diff_req = Request::builder()
            .method("GET")
            .uri(format!("/api/repos/diff?thread={thread}&scope=branch&path=committed.txt"))
            .header(header::HOST, HOST)
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
            .unwrap();
        let (status, branch_diff_body) = call(&server, branch_diff_req).await;
        assert_eq!(status, StatusCode::OK);
        let branch_diff: Value = serde_json::from_str(&branch_diff_body).unwrap();
        assert!(branch_diff["diff"].as_str().unwrap().contains("+one"));

        let turn_diff_req = Request::builder()
            .method("GET")
            .uri(format!("/api/repos/diff?thread={thread}&scope=turn"))
            .header(header::HOST, HOST)
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
            .unwrap();
        let (status, turn_body) = call(&server, turn_diff_req).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(turn_body.contains("the turn scope comes from the app-server"));

        // Refuse traversal in path=
        for bad_path in ["/etc/passwd", "../secret", "a/../b"] {
            let bad_req = Request::builder()
                .method("GET")
                .uri(format!("/api/repos/diff?thread={thread}&scope=uncommitted&path={bad_path}"))
                .header(header::HOST, HOST)
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap();
            let (status, _) = call(&server, bad_req).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }

        // 3. GET /api/repos/log
        let log_req = Request::builder()
            .method("GET")
            .uri(format!("/api/repos/log?thread={thread}"))
            .header(header::HOST, HOST)
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
            .unwrap();
        let (status, log_body) = call(&server, log_req).await;
        assert_eq!(status, StatusCode::OK, "{log_body}");
        let commits: Value = serde_json::from_str(&log_body).unwrap();
        let commits_arr = commits.as_array().unwrap();
        assert_eq!(commits_arr.len(), 1);
        assert_eq!(commits_arr[0]["subject"], "add committed file");
        assert_eq!(commits_arr[0]["author"], "dev");
        assert!(commits_arr[0]["id"].as_str().unwrap().len() >= 40);

        // 4. Unknown thread id is refused on state, diff, and log.
        for uri in [
            "/api/repos/state?thread=deadbeef",
            "/api/repos/diff?thread=deadbeef&scope=uncommitted",
            "/api/repos/log?thread=deadbeef",
        ] {
            let req = Request::builder()
                .method("GET")
                .uri(uri)
                .header(header::HOST, HOST)
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap();
            let (status, _) = call(&server, req).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "expected 404 for {uri}");
        }
    }

    async fn get_nonce(server: &Arc<Server>, cookie: &str, thread: &str, intent: &str) -> String {
        let req = Request::builder()
            .method("GET")
            .uri(format!("/api/repos/state?thread={thread}&intent={intent}"))
            .header(header::HOST, HOST)
            .header(header::COOKIE, cookie)
            .body(Body::empty())
            .unwrap();
        let (status, body) = call(server, req).await;
        assert_eq!(status, StatusCode::OK, "failed to get nonce for {intent}: {body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        let nonce = v["confirm"].as_str().unwrap().to_string();
        assert_eq!(nonce.len(), 32);
        assert!(nonce.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        nonce
    }

    async fn post_json(server: &Arc<Server>, cookie: &str, uri: &str, payload: Value) -> (StatusCode, Value, String) {
        let req = Request::builder()
            .method("POST")
            .uri(uri)
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, cookie)
            .body(Body::from(payload.to_string()))
            .unwrap();
        let (status, body) = call(server, req).await;
        let parsed = serde_json::from_str::<Value>(&body).unwrap_or(Value::Null);
        (status, parsed, body)
    }

    async fn get_json(server: &Arc<Server>, cookie: &str, uri: &str) -> (StatusCode, Value, String) {
        let req = Request::builder()
            .method("GET")
            .uri(uri)
            .header(header::HOST, HOST)
            .header(header::COOKIE, cookie)
            .body(Body::empty())
            .unwrap();
        let (status, body) = call(server, req).await;
        let parsed = serde_json::from_str::<Value>(&body).unwrap_or(Value::Null);
        (status, parsed, body)
    }

    fn git_stdout(cwd: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", cwd)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["-c", "protocol.file.allow=always"])
            .current_dir(cwd)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed in {}: {}",
            cwd.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[tokio::test]
    async fn confirmation_nonces_enforce_presence_thread_intent_caller_and_single_use() {
        let s = scratch("nonces");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, _forge, _forge_task) = start_fake_forge_with_state(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "private": true,
                "archived": false,
                "mirror": false,
                "updated_at": "2015-10-20T12:00:00Z",
                "permissions": { "push": true },
                "clone_url": format!("file://{}", bare.display())
            }
        ]))
        .await;

        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            s.dir.join("user/.gitconfig"),
            "[user]\n\tname = owner\n\temail = owner@127.0.0.1\n",
        )
        .unwrap();
        let cookie1 = owner_cookie(&server).await;
        // Another caller: a second owner session has its own nonce identity.
        let cookie2 = owner_cookie(&server).await;

        let (_, open1, _) = post_json(
            &server,
            &cookie1,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let thread1 = open1["thread"].as_str().unwrap().to_string();
        let wt1 = PathBuf::from(open1["cwd"].as_str().unwrap());

        let (_, open2, _) = post_json(
            &server,
            &cookie1,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c2" }),
        )
        .await;
        let thread2 = open2["thread"].as_str().unwrap().to_string();

        // Unknown intent in GET /api/repos/state is refused with 400.
        let bad_intent_req = Request::builder()
            .method("GET")
            .uri(format!("/api/repos/state?thread={thread1}&intent=bogus"))
            .header(header::HOST, HOST)
            .header(header::COOKIE, &cookie1)
            .body(Body::empty())
            .unwrap();
        let (st, _) = call(&server, bad_intent_req).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        for (uri, intent, other_intent) in [
            ("/api/repos/commit", "commit", "push"),
            ("/api/repos/push", "push", "commit"),
            ("/api/repos/update", "update", "push"),
            ("/api/repos/merge", "merge", "pr"),
            ("/api/repos/pr", "pr", "merge"),
            ("/api/repos/main", "main", "push"),
        ] {
            // 1. Without a nonce
            let (status, _, body) = post_json(
                &server,
                &cookie1,
                uri,
                json!({ "thread": thread1, "message": "msg" }),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "missing nonce on {uri}: {body}");
            assert!(body.contains("confirmation missing or expired"), "{body}");

            // 2. With another thread's nonce
            let nonce_other_thread = get_nonce(&server, &cookie1, &thread2, intent).await;
            let (status, _, body) = post_json(
                &server,
                &cookie1,
                uri,
                json!({ "thread": thread1, "message": "msg", "confirm": nonce_other_thread }),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "other thread nonce on {uri}: {body}");
            assert!(body.contains("confirmation missing or expired"), "{body}");

            // 3. With another intent's nonce
            let nonce_other_intent = get_nonce(&server, &cookie1, &thread1, other_intent).await;
            let (status, _, body) = post_json(
                &server,
                &cookie1,
                uri,
                json!({ "thread": thread1, "message": "msg", "confirm": nonce_other_intent }),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "other intent nonce on {uri}: {body}");
            assert!(body.contains("confirmation missing or expired"), "{body}");

            // 4. With another caller's nonce
            let nonce_other_caller = get_nonce(&server, &cookie2, &thread1, intent).await;
            let (status, _, body) = post_json(
                &server,
                &cookie1,
                uri,
                json!({ "thread": thread1, "message": "msg", "confirm": nonce_other_caller }),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "other caller nonce on {uri}: {body}");
            assert!(body.contains("confirmation missing or expired"), "{body}");
        }

        // 5. A used nonce is single-use and refused on replay for every route.
        std::fs::write(wt1.join("file.txt"), "hello\n").unwrap();
        let commit_nonce = get_nonce(&server, &cookie1, &thread1, "commit").await;
        let (status, _, body) = post_json(
            &server,
            &cookie1,
            "/api/repos/commit",
            json!({ "thread": thread1, "message": "first commit", "confirm": commit_nonce }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");

        // Replay the same commit_nonce: must be 409 "confirmation missing or expired".
        std::fs::write(wt1.join("file.txt"), "hello again\n").unwrap();
        let (status, _, body) = post_json(
            &server,
            &cookie1,
            "/api/repos/commit",
            json!({ "thread": thread1, "message": "replay commit", "confirm": commit_nonce }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.contains("confirmation missing or expired"), "{body}");
    }

    #[tokio::test]
    async fn repo_commit_refuses_detached_checkout_before_staging() {
        let s = scratch("detached-commit");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, _forge, _forge_task) = start_fake_forge_with_state(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "private": true,
                "archived": false,
                "mirror": false,
                "updated_at": "2015-10-20T12:00:00Z",
                "permissions": { "push": true },
                "clone_url": format!("file://{}", bare.display())
            }
        ]))
        .await;

        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        let cookie = owner_cookie(&server).await;

        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let thread = open["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());

        std::fs::write(
            s.dir.join("user/.gitconfig"),
            "[user]\nname = Test\nemail = test@example.invalid\n",
        )
        .unwrap();
        let branch = format!("refs/heads/phone/{thread}");
        let before = git_stdout(&wt, &["rev-parse", &branch]);
        git_sync(&wt, &["checkout", "--detach"]);
        std::fs::write(wt.join("detached.txt"), "preserve this work\n").unwrap();

        let (_, state, _) = get_json(&server, &cookie, &format!("/api/repos/state?thread={thread}")).await;
        let confirm = get_nonce(&server, &cookie, &thread, "commit").await;
        let (status, _, body) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "detached work", "confirm": confirm }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.contains("detached"), "{body}");
        assert!(state["branch_mismatch"].as_str().is_some_and(|warning| warning.contains("detached")), "{state}");
        assert_eq!(git_stdout(&wt, &["rev-parse", "HEAD"]), before);
        assert_eq!(git_stdout(&wt, &["rev-parse", &branch]), before);
        assert!(git_stdout(&wt, &["diff", "--cached", "--name-only"]).is_empty());
        assert_eq!(std::fs::read_to_string(wt.join("detached.txt")).unwrap(), "preserve this work\n");
    }

    #[tokio::test]
    async fn commit_uses_owner_identity_without_trailers_and_refuses_missing_identity_or_empty() {
        let s = scratch("commit");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, _forge, _forge_task) = start_fake_forge_with_state(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "private": true,
                "archived": false,
                "mirror": false,
                "updated_at": "2015-10-20T12:00:00Z",
                "permissions": { "push": true },
                "clone_url": format!("file://{}", bare.display())
            }
        ]))
        .await;

        let (server, _probe) = test_server(&s.dir, Some(forge_url.clone()), true);
        let cookie = owner_cookie(&server).await;

        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let thread = open["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());

        std::fs::write(wt.join("new.txt"), "alpha\nbeta\n").unwrap();

        // 1. Refused when ~/.gitconfig has no user.name / user.email.
        let nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let (status, _, body) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "try commit", "confirm": nonce }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.contains("user.name"), "{body}");

        // 2. Write owner identity to scratch home's .gitconfig.
        std::fs::write(
            s.dir.join("user/.gitconfig"),
            "[user]\n\tname = dgxcoder\n\temail = dgxcoder@127.0.0.1\n",
        )
        .unwrap();

        // Empty message and > 5000 char message are refused with 400.
        let nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let (status, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "   ", "confirm": nonce }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let long_msg = "x".repeat(5001);
        let (status, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": long_msg, "confirm": nonce }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // 3. Valid commit stages tracked and untracked files, uses .gitconfig identity, and adds no trailer.
        std::fs::write(wt.join("README.md"), "# Demo\nupdated line\n").unwrap();
        let nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let (status, res, body) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "clean change", "confirm": nonce }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(res["commit"].as_str().unwrap().len(), 40);
        assert_eq!(res["added"], 3);
        assert_eq!(res["removed"], 1);
        let files = res["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);

        let log_body = git_stdout(&wt, &["log", "-1", "--format=%B"]);
        assert_eq!(log_body.trim(), "clean change");
        assert!(!log_body.to_ascii_lowercase().contains("co-authored"));
        assert!(!log_body.to_ascii_lowercase().contains("signed-off"));
        let log_id = git_stdout(&wt, &["log", "-1", "--format=%an <%ae>|%cn <%ce>"]);
        assert_eq!(log_id.trim(), "dgxcoder <dgxcoder@127.0.0.1>|dgxcoder <dgxcoder@127.0.0.1>");

        // 4. Nothing to commit -> 409 "nothing to commit".
        let nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let (status, _, body) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "empty commit", "confirm": nonce }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.contains("nothing to commit"), "{body}");
    }

    #[tokio::test]
    async fn push_sends_only_phone_branch_never_forces_and_checks_anonymity_and_readonly() {
        let s = scratch("push-anon");
        let pub_bare = make_bare_repo(&s.dir, "org/pubrepo");
        let priv_bare = make_bare_repo(&s.dir, "org/privrepo");
        let arch_bare = make_bare_repo(&s.dir, "org/archrepo");

        // Create a second branch `keep-me` on pub_bare to verify push touches only phone/<thread>.
        let seed_pub = s.dir.join("seed-work").join("org_pubrepo");
        git_sync(&seed_pub, &["checkout", "-b", "keep-me"]);
        std::fs::write(seed_pub.join("keep.txt"), "untouched\n").unwrap();
        git_sync(&seed_pub, &["add", "keep.txt"]);
        git_sync(&seed_pub, &["commit", "-m", "keep branch"]);
        git_sync(&seed_pub, &["push", "origin", "keep-me"]);
        git_sync(&seed_pub, &["checkout", "main"]);
        let before_refs = git_stdout(&pub_bare, &["show-ref"]);

        let (forge_url, _forge, _forge_task) = start_fake_forge_with_state(json!([
            {
                "full_name": "org/pubrepo",
                "default_branch": "main",
                "private": false,
                "archived": false,
                "mirror": false,
                "updated_at": "2015-10-20T12:00:00Z",
                "permissions": { "push": true },
                "clone_url": format!("file://{}", pub_bare.display())
            },
            {
                "full_name": "org/privrepo",
                "default_branch": "main",
                "private": true,
                "archived": false,
                "mirror": false,
                "updated_at": "2015-10-20T12:00:00Z",
                "permissions": { "push": true },
                "clone_url": format!("file://{}", priv_bare.display())
            },
            {
                "full_name": "org/archrepo",
                "default_branch": "main",
                "private": false,
                "archived": true,
                "mirror": false,
                "updated_at": "2015-10-20T12:00:00Z",
                "permissions": { "push": false },
                "clone_url": format!("file://{}", arch_bare.display())
            }
        ]))
        .await;

        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            s.dir.join("user/.gitconfig"),
            "[user]\n\tname = owner\n\temail = owner@127.0.0.1\n",
        )
        .unwrap();
        let cookie = owner_cookie(&server).await;

        // 1. Open pubrepo and push with no denylist file on node -> passes with "no denylist on this node".
        let (_, open_pub, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/pubrepo", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let pub_thread = open_pub["thread"].as_str().unwrap().to_string();
        let pub_wt = PathBuf::from(open_pub["cwd"].as_str().unwrap());

        std::fs::write(pub_wt.join("clean.txt"), "safe line\n").unwrap();
        let c_nonce = get_nonce(&server, &cookie, &pub_thread, "commit").await;
        let (st, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": pub_thread, "message": "safe commit", "confirm": c_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let p_nonce = get_nonce(&server, &cookie, &pub_thread, "push").await;
        let (st, push_res, push_body) = post_json(
            &server,
            &cookie,
            "/api/repos/push",
            json!({ "thread": pub_thread, "confirm": p_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{push_body}");
        assert_eq!(push_res["pushed"], 1);
        assert_eq!(push_res["branch"], format!("phone/{pub_thread}"));
        assert_eq!(push_res["anonymity_check"], "no denylist on this node");

        // Inspect bare origin's refs: only refs/heads/phone/<pub_thread> was added; main and keep-me are unchanged.
        let after_refs = git_stdout(&pub_bare, &["show-ref"]);
        for line in before_refs.lines() {
            assert!(after_refs.lines().any(|l| l == line), "existing ref changed: {line}");
        }
        let added_refs: Vec<&str> = after_refs
            .lines()
            .filter(|l| !before_refs.lines().any(|b| b == *l))
            .collect();
        assert_eq!(added_refs.len(), 1);
        assert!(added_refs[0].ends_with(&format!("refs/heads/phone/{pub_thread}")));

        // 2. Write denylist file; a denylisted string in a pushed file is refused with 422 {file, line, entry}
        // and the response body does NOT contain the matched string or denylist entry text.
        std::fs::write(
            s.dir.join("user/.config/dreamference/anonymity-denylist.txt"),
            "# denylist comment\n\nbox-sentinel-alpha\n\\w*leakedword\\w*\n",
        )
        .unwrap();

        std::fs::write(pub_wt.join("src_file.txt"), "line one\nreach BOX-SENTINEL-ALPHA here\nline three\n").unwrap();
        let c_nonce = get_nonce(&server, &cookie, &pub_thread, "commit").await;
        let (st, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": pub_thread, "message": "touch file", "confirm": c_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let p_nonce = get_nonce(&server, &cookie, &pub_thread, "push").await;
        let (st, anon_res, anon_body) = post_json(
            &server,
            &cookie,
            "/api/repos/push",
            json!({ "thread": pub_thread, "confirm": p_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{anon_body}");
        assert_eq!(anon_res["refused"], "anonymity");
        assert!(!anon_body.to_ascii_lowercase().contains("box-sentinel-alpha"), "{anon_body}");
        assert!(!anon_body.to_ascii_lowercase().contains("leakedword"), "{anon_body}");
        let findings = anon_res["findings"].as_array().unwrap();
        assert!(
            findings.iter().any(|f| f["file"] == "src_file.txt" && f["line"] == 2 && f["entry"] == 1),
            "{anon_body}"
        );

        // 3. Reset that commit and test a denylisted string in a commit message.
        git_sync(&pub_wt, &["reset", "--hard", "HEAD~1"]);
        std::fs::write(pub_wt.join("clean2.txt"), "harmless text\n").unwrap();
        let c_nonce = get_nonce(&server, &cookie, &pub_thread, "commit").await;
        let (st, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": pub_thread, "message": "fix my_leakedword_value in config", "confirm": c_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let p_nonce = get_nonce(&server, &cookie, &pub_thread, "push").await;
        let (st, msg_res, msg_body) = post_json(
            &server,
            &cookie,
            "/api/repos/push",
            json!({ "thread": pub_thread, "confirm": p_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{msg_body}");
        assert_eq!(msg_res["refused"], "anonymity");
        assert!(!msg_body.to_ascii_lowercase().contains("leakedword"), "{msg_body}");
        let msg_findings = msg_res["findings"].as_array().unwrap();
        assert!(
            msg_findings.iter().any(|f| f["file"] == "commit message" && f["line"] == 0 && f["entry"] == 2),
            "{msg_body}"
        );

        // 4. Private repository skips the anonymity check.
        let (_, open_priv, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/privrepo", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let priv_thread = open_priv["thread"].as_str().unwrap().to_string();
        let priv_wt = PathBuf::from(open_priv["cwd"].as_str().unwrap());
        std::fs::write(priv_wt.join("private.txt"), "contains box-sentinel-alpha in private repo\n").unwrap();
        let c_nonce = get_nonce(&server, &cookie, &priv_thread, "commit").await;
        let (st, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": priv_thread, "message": "private commit", "confirm": c_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let p_nonce = get_nonce(&server, &cookie, &priv_thread, "push").await;
        let (st, priv_push_res, priv_push_body) = post_json(
            &server,
            &cookie,
            "/api/repos/push",
            json!({ "thread": priv_thread, "confirm": p_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{priv_push_body}");
        assert_eq!(priv_push_res["pushed"], 1);

        // 5. Diverged remote branch on priv_bare refuses push rather than force-overwriting.
        let seed_priv = s.dir.join("seed-work").join("org_privrepo");
        git_sync(&seed_priv, &["fetch", "origin"]);
        git_sync(&seed_priv, &["checkout", "-B", &format!("phone/{priv_thread}"), "origin/main"]);
        std::fs::write(seed_priv.join("diverged.txt"), "remote diverged\n").unwrap();
        git_sync(&seed_priv, &["add", "diverged.txt"]);
        git_sync(&seed_priv, &["commit", "-m", "diverged remote commit"]);
        git_sync(&seed_priv, &["push", "--force", "origin", &format!("phone/{priv_thread}")]);
        let remote_sha_before = git_stdout(&priv_bare, &["rev-parse", &format!("refs/heads/phone/{priv_thread}")]);

        std::fs::write(priv_wt.join("local2.txt"), "local commit\n").unwrap();
        let c_nonce = get_nonce(&server, &cookie, &priv_thread, "commit").await;
        let (st, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": priv_thread, "message": "local after diverge", "confirm": c_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let p_nonce = get_nonce(&server, &cookie, &priv_thread, "push").await;
        let (st, div_res, div_body) = post_json(
            &server,
            &cookie,
            "/api/repos/push",
            json!({ "thread": priv_thread, "confirm": p_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_GATEWAY, "{div_body}");
        assert_eq!(div_res["refused"], "forge");
        assert!(
            div_res["reason"].as_str().unwrap().contains("the forge's branch moved; /update first"),
            "{div_body}"
        );
        let remote_sha_after = git_stdout(&priv_bare, &["rev-parse", &format!("refs/heads/phone/{priv_thread}")]);
        assert_eq!(remote_sha_before, remote_sha_after, "push must never overwrite diverged remote branch");

        // 6. Archived / read-only repository refuses push (and commit/update/pr/merge).
        let (_, open_arch, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/archrepo", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let arch_thread = open_arch["thread"].as_str().unwrap().to_string();
        for (uri, intent) in [
            ("/api/repos/commit", "commit"),
            ("/api/repos/push", "push"),
            ("/api/repos/update", "update"),
            ("/api/repos/pr", "pr"),
            ("/api/repos/merge", "merge"),
        ] {
            let nonce = get_nonce(&server, &cookie, &arch_thread, intent).await;
            let (st, _, body) = post_json(
                &server,
                &cookie,
                uri,
                json!({ "thread": arch_thread, "message": "nope", "confirm": nonce }),
            )
            .await;
            assert_eq!(st, StatusCode::FORBIDDEN, "expected 403 on {uri}: {body}");
            assert!(body.contains("this repository is read-only on the forge"), "{body}");
        }
    }

    /// A phone checkout whose `/update` stopped in a conflict: `main` on the forge and the
    /// phone branch each committed their own content of every file in `files`
    /// (`None`: that side removed it).
    async fn conflicted_checkout(
        name: &str,
        files: &[(&str, Option<&[u8]>, Option<&[u8]>)],
    ) -> (Scratch, Arc<Server>, String, String, PathBuf) {
        let s = scratch(name);
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, _forge, _forge_task) = start_fake_forge_with_state(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "private": true,
                "archived": false,
                "mirror": false,
                "updated_at": "2015-10-20T12:00:00Z",
                "permissions": { "push": true },
                "clone_url": format!("file://{}", bare.display())
            }
        ]))
        .await;

        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            s.dir.join("user/.gitconfig"),
            "[user]\n\tname = Test\n\temail = test@example.invalid\n",
        )
        .unwrap();
        let cookie = owner_cookie(&server).await;

        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let thread = open["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());

        let seed_work = s.dir.join("seed-work").join("org_widget");
        for (path, main, _) in files {
            match main {
                Some(content) => std::fs::write(seed_work.join(path), content).unwrap(),
                None => std::fs::remove_file(seed_work.join(path)).unwrap(),
            }
        }
        git_sync(&seed_work, &["add", "-A"]);
        git_sync(&seed_work, &["commit", "-m", "main edit"]);
        git_sync(&seed_work, &["push", "origin", "main"]);

        for (path, _, phone) in files {
            match phone {
                Some(content) => std::fs::write(wt.join(path), content).unwrap(),
                None => std::fs::remove_file(wt.join(path)).unwrap(),
            }
        }
        let (status, body) = commit_thread(&server, &cookie, &thread).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let nonce = get_nonce(&server, &cookie, &thread, "update").await;
        let (status, _, body) = post_json(
            &server,
            &cookie,
            "/api/repos/update",
            json!({ "thread": thread, "confirm": nonce }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(!git_stdout(&wt, &["ls-files", "-u"]).is_empty());
        (s, server, cookie, thread, wt)
    }

    async fn commit_thread(server: &Arc<Server>, cookie: &str, thread: &str) -> (StatusCode, String) {
        let nonce = get_nonce(server, cookie, thread, "commit").await;
        let (status, _, body) = post_json(
            server,
            cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "merge", "confirm": nonce }),
        )
        .await;
        (status, body)
    }

    /// The agent edits the files but cannot stage: its sandbox holds `.git` read-only.
    #[tokio::test]
    async fn repo_commit_completes_a_merge_the_agent_resolved() {
        let (_s, server, cookie, thread, wt) =
            conflicted_checkout("resolved-commit", &[("README.md", Some(b"main\n"), Some(b"phone\n"))]).await;
        std::fs::write(wt.join("README.md"), "resolved\n").unwrap();

        let (status, body) = commit_thread(&server, &cookie, &thread).await;

        assert_eq!(status, StatusCode::OK, "{body}");
        let parents = git_stdout(&wt, &["rev-list", "--parents", "-n", "1", "HEAD"]);
        assert_eq!(parents.split_whitespace().count(), 3, "{parents}");
        assert_eq!(git_stdout(&wt, &["show", "HEAD:README.md"]), "resolved\n");
        assert_eq!(git_stdout(&wt, &["ls-files", "-u"]), "");
    }

    #[tokio::test]
    async fn repo_commit_refuses_while_one_file_keeps_its_markers() {
        let (_s, server, cookie, thread, wt) = conflicted_checkout(
            "one-marked-commit",
            &[("README.md", Some(b"main\n"), Some(b"phone\n")), ("NOTES.md", Some(b"main\n"), Some(b"phone\n"))],
        )
        .await;
        std::fs::write(wt.join("README.md"), "resolved\n").unwrap();
        let before = (git_stdout(&wt, &["rev-parse", "HEAD"]), git_stdout(&wt, &["ls-files", "-s"]));

        let (status, body) = commit_thread(&server, &cookie, &thread).await;

        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.contains("unmerged"), "{body}");
        assert_eq!((git_stdout(&wt, &["rev-parse", "HEAD"]), git_stdout(&wt, &["ls-files", "-s"])), before);

        // Removing the file resolves it too.
        std::fs::remove_file(wt.join("NOTES.md")).unwrap();
        let (status, body) = commit_thread(&server, &cookie, &thread).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(git_stdout(&wt, &["ls-tree", "--name-only", "HEAD"]), "README.md\n");
    }

    #[tokio::test]
    async fn repo_commit_refuses_an_untouched_conflict_without_markers() {
        for (name, main, phone) in [
            ("binary-commit", Some(&b"main\0"[..]), Some(&b"phone\0"[..])),
            ("removed-by-main-commit", None, Some(&b"phone\n"[..])),
            ("removed-by-phone-commit", Some(&b"main\n"[..]), None),
        ] {
            let (_s, server, cookie, thread, wt) = conflicted_checkout(name, &[("README.md", main, phone)]).await;
            let before = git_stdout(&wt, &["rev-parse", "HEAD"]);

            let (status, body) = commit_thread(&server, &cookie, &thread).await;

            assert_eq!(status, StatusCode::CONFLICT, "{name}: {body}");
            assert!(body.contains("unmerged"), "{name}: {body}");
            assert_eq!(git_stdout(&wt, &["rev-parse", "HEAD"]), before, "{name}");

            std::fs::write(wt.join("README.md"), "resolved\n").unwrap();
            let (status, body) = commit_thread(&server, &cookie, &thread).await;
            assert_eq!(status, StatusCode::OK, "{name}: {body}");
        }
    }

    #[tokio::test]
    async fn repo_commit_refuses_unmerged_index() {
        let s = scratch("unmerged-commit");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, _forge, _forge_task) = start_fake_forge_with_state(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "private": true,
                "archived": false,
                "mirror": false,
                "updated_at": "2015-10-20T12:00:00Z",
                "permissions": { "push": true },
                "clone_url": format!("file://{}", bare.display())
            }
        ]))
        .await;

        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            s.dir.join("user/.gitconfig"),
            "[user]\n\tname = Test\n\temail = test@example.invalid\n",
        )
        .unwrap();
        let cookie = owner_cookie(&server).await;

        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let thread = open["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());

        // Advance `main` on the forge bare repo with a conflicting edit to README.md.
        let seed_work = s.dir.join("seed-work").join("org_widget");
        std::fs::write(seed_work.join("README.md"), "# Demo\nmain branch change\n").unwrap();
        git_sync(&seed_work, &["add", "README.md"]);
        git_sync(&seed_work, &["commit", "-m", "main edit"]);
        git_sync(&seed_work, &["push", "origin", "main"]);

        // Make a conflicting commit on phone/<thread>.
        std::fs::write(wt.join("README.md"), "# Demo\nphone branch change\n").unwrap();
        let c_nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let (st, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "phone edit", "confirm": c_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let nonce = get_nonce(&server, &cookie, &thread, "update").await;
        let (status, _, body) = post_json(
            &server,
            &cookie,
            "/api/repos/update",
            json!({ "thread": thread, "confirm": nonce }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        let before = git_stdout(&wt, &["rev-parse", "HEAD"]);
        let unmerged = git_stdout(&wt, &["ls-files", "-u"]);
        assert_eq!(unmerged.lines().count(), 3, "{unmerged}");

        let nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let (status, _, body) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "merge", "confirm": nonce }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.contains("unmerged"), "{body}");
        assert_eq!(git_stdout(&wt, &["rev-parse", "HEAD"]), before);
        assert_eq!(git_stdout(&wt, &["ls-files", "-u"]), unmerged);

        std::fs::write(wt.join("README.md"), "# Demo\nresolved\n").unwrap();
        git_sync(&wt, &["add", "README.md"]);
        let nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let (status, _, body) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "resolved merge", "confirm": nonce }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(git_stdout(&wt, &["rev-list", "--parents", "-n", "1", "HEAD"]).split_whitespace().count(), 3);
    }

    #[tokio::test]
    async fn update_merges_default_reports_conflicts_and_aborts_cleanly() {
        let s = scratch("update");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, _forge, _forge_task) = start_fake_forge_with_state(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "private": true,
                "archived": false,
                "mirror": false,
                "updated_at": "2015-10-20T12:00:00Z",
                "permissions": { "push": true },
                "clone_url": format!("file://{}", bare.display())
            }
        ]))
        .await;

        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            s.dir.join("user/.gitconfig"),
            "[user]\n\tname = owner\n\temail = owner@127.0.0.1\n",
        )
        .unwrap();
        let cookie = owner_cookie(&server).await;

        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let thread = open["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());

        // Advance `main` on the forge bare repo with a conflicting edit to README.md.
        let seed_work = s.dir.join("seed-work").join("org_widget");
        std::fs::write(seed_work.join("README.md"), "# Demo\nmain branch change\n").unwrap();
        git_sync(&seed_work, &["add", "README.md"]);
        git_sync(&seed_work, &["commit", "-m", "main edit"]);
        git_sync(&seed_work, &["push", "origin", "main"]);

        // Make a conflicting commit on phone/<thread>.
        std::fs::write(wt.join("README.md"), "# Demo\nphone branch change\n").unwrap();
        let c_nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let (st, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "phone edit", "confirm": c_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        // 1. POST /api/repos/update leaves conflict markers in README.md and answers 409 {conflicts: ["README.md"]}.
        let u_nonce = get_nonce(&server, &cookie, &thread, "update").await;
        let (st, u_res, u_body) = post_json(
            &server,
            &cookie,
            "/api/repos/update",
            json!({ "thread": thread, "confirm": u_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT, "{u_body}");
        assert_eq!(u_res["conflicts"], json!(["README.md"]));
        let readme_conflict = std::fs::read_to_string(wt.join("README.md")).unwrap();
        assert!(readme_conflict.contains("<<<<<<<"), "{readme_conflict}");
        let (_, mid_state, _) = get_json(&server, &cookie, &format!("/api/repos/state?thread={thread}")).await;
        assert_eq!(mid_state["merge_in_progress"], json!(true), "{mid_state}");
        assert_eq!(mid_state["allow_main"], json!(false), "{mid_state}");

        // 2. POST /api/repos/update with abort: true restores a clean working tree.
        let a_nonce = get_nonce(&server, &cookie, &thread, "update").await;
        let (st, a_res, a_body) = post_json(
            &server,
            &cookie,
            "/api/repos/update",
            json!({ "thread": thread, "confirm": a_nonce, "abort": true }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{a_body}");
        assert_eq!(a_res["aborted"], json!(true));
        // Git for Windows checks text out with CRLF line ends.
        let readme_restored = std::fs::read_to_string(wt.join("README.md")).unwrap().replace("\r\n", "\n");
        assert_eq!(readme_restored, "# Demo\nphone branch change\n");
        // On Windows the checkout's line ends follow the box's git config, which git status may
        // report as a change; the content is checked above.
        #[cfg(unix)]
        {
            let status_porcelain = git_stdout(&wt, &["status", "--porcelain"]);
            assert!(status_porcelain.trim().is_empty(), "expected clean tree after abort: {status_porcelain}");
        }
        let (_, after_state, _) = get_json(&server, &cookie, &format!("/api/repos/state?thread={thread}")).await;
        assert_eq!(after_state["merge_in_progress"], json!(false), "{after_state}");
    }

    #[tokio::test]
    async fn pr_and_merge_routes_drive_forge_api_and_respect_status_and_mergeable() {
        let s = scratch("pr-merge");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, forge, _forge_task) = start_fake_forge_with_state(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "private": true,
                "archived": false,
                "mirror": false,
                "updated_at": "2015-10-20T12:00:00Z",
                "permissions": { "push": true },
                "clone_url": format!("file://{}", bare.display())
            }
        ]))
        .await;

        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            s.dir.join("user/.gitconfig"),
            "[user]\n\tname = owner\n\temail = owner@127.0.0.1\n",
        )
        .unwrap();
        let cookie = owner_cookie(&server).await;

        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let thread = open["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());

        std::fs::write(wt.join("feature.txt"), "new feature\n").unwrap();
        let c_nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let (st, c_res, _) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "secret commit message", "confirm": c_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let head_sha = c_res["commit"].as_str().unwrap().to_string();

        // 1. POST /api/repos/pr pushes automatically and creates PR #1 with relative proxy URL.
        let pr_nonce = get_nonce(&server, &cookie, &thread, "pr").await;
        let (st, pr_res, pr_body) = post_json(
            &server,
            &cookie,
            "/api/repos/pr",
            json!({ "thread": thread, "confirm": pr_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{pr_body}");
        assert_eq!(pr_res["number"], 1);
        assert_eq!(pr_res["url"], "/forge/org/widget/pulls/1");

        // Verify PR title on the forge stand-in is "phone/<thread> from org/widget" and never commit text.
        {
            let pulls = forge.pulls.lock().unwrap();
            assert_eq!(pulls.len(), 1);
            assert_eq!(pulls[0].title, format!("phone/{thread} from org/widget"));
            assert!(!pulls[0].title.contains("secret commit message"));
        }

        // Calling /api/repos/pr again reuses the existing open PR without creating a second one.
        let pr_nonce2 = get_nonce(&server, &cookie, &thread, "pr").await;
        let (st, pr_res2, _) = post_json(
            &server,
            &cookie,
            "/api/repos/pr",
            json!({ "thread": thread, "confirm": pr_nonce2 }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(pr_res2["number"], 1);
        assert_eq!(forge.pulls.lock().unwrap().len(), 1);

        // 2. Red commit status ("failure") refuses merge with 409 "a required check is red".
        forge.set_status(&head_sha, "failure", 1);
        let m_nonce = get_nonce(&server, &cookie, &thread, "merge").await;
        let (st, _, m_body) = post_json(
            &server,
            &cookie,
            "/api/repos/merge",
            json!({ "thread": thread, "confirm": m_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT, "{m_body}");
        assert!(m_body.contains("a required check is red"), "{m_body}");

        // 3. Pending commit status with total_count > 0 refuses merge with 409 "checks are still running".
        forge.set_status(&head_sha, "pending", 2);
        let m_nonce = get_nonce(&server, &cookie, &thread, "merge").await;
        let (st, _, m_body) = post_json(
            &server,
            &cookie,
            "/api/repos/merge",
            json!({ "thread": thread, "confirm": m_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT, "{m_body}");
        assert!(m_body.contains("checks are still running"), "{m_body}");

        // 4. Green status but mergeable = false refuses merge with 409 "conflicts with main: /update, then /merge".
        forge.set_status(&head_sha, "success", 1);
        forge.set_mergeable(1, false);
        let m_nonce = get_nonce(&server, &cookie, &thread, "merge").await;
        let (st, _, m_body) = post_json(
            &server,
            &cookie,
            "/api/repos/merge",
            json!({ "thread": thread, "confirm": m_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT, "{m_body}");
        assert!(m_body.contains("conflicts with main: /update, then /merge"), "{m_body}");

        // 5. Green status and mergeable = true merges with {"Do": "merge"} and answers {merged: true, branch, into},
        // also when the forge's first answer still reports the pull request unmergeable while it checks it.
        forge.set_mergeable(1, true);
        forge.checking_reads.store(1, Ordering::Relaxed);
        let m_nonce = get_nonce(&server, &cookie, &thread, "merge").await;
        let (st, m_res, m_body) = post_json(
            &server,
            &cookie,
            "/api/repos/merge",
            json!({ "thread": thread, "confirm": m_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{m_body}");
        assert_eq!(m_res["merged"], true);
        assert_eq!(m_res["branch"], format!("phone/{thread}"));
        assert_eq!(m_res["into"], "main");

        let recorded = forge.requests.lock().unwrap();
        assert!(recorded.iter().any(|(method, path, body)| {
            method == "POST" && path == "/api/v1/repos/org/widget/pulls/1/merge" && body["Do"] == "merge"
        }));
    }

    #[tokio::test]
    async fn bound_confirmations_pin_commit_branch_and_base_refuse_replay_expiry_and_moves() {
        let s = scratch("bound-confirm");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, forge, _forge_task) = start_fake_forge_with_state(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "private": true,
                "archived": false,
                "mirror": false,
                "updated_at": "2015-10-20T12:00:00Z",
                "permissions": { "push": true },
                "clone_url": format!("file://{}", bare.display())
            }
        ]))
        .await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            s.dir.join("user/.gitconfig"),
            "[user]\n\tname = owner\n\temail = owner@127.0.0.1\n",
        )
        .unwrap();
        std::fs::write(
            server.config.user_config.as_ref().unwrap(),
            "[chat_repos]\nallow_main = [\"org/widget\"]\n",
        )
        .unwrap();
        let owner = owner_cookie(&server).await;
        let bridge = bridge_session_cookie(&server).await;

        let (_, open, _) = post_json(
            &server,
            &owner,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "telegram", "chat": "chat42" }),
        )
        .await;
        let thread = open["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());
        let branch = format!("phone/{thread}");
        let remote_ref = format!("refs/heads/{branch}");
        let commit = |text: &'static str| {
            let server = server.clone();
            let bridge = bridge.clone();
            let thread = thread.clone();
            let wt = wt.clone();
            async move {
                std::fs::write(wt.join("feature.txt"), text).unwrap();
                let nonce = get_nonce(&server, &bridge, &thread, "commit").await;
                let (st, _, body) = post_json(
                    &server,
                    &bridge,
                    "/api/repos/commit",
                    json!({ "thread": thread, "message": "change", "confirm": nonce }),
                )
                .await;
                assert_eq!(st, StatusCode::OK, "{body}");
            }
        };
        commit("one\n").await;

        // 1. `/current` names the checkout this chat opened, and says its notices reach the chat.
        let (_, curr, _) = get_json(
            &server,
            &bridge,
            "/api/repos/current?bridge=telegram&chat=chat42&repo=org/widget",
        )
        .await;
        assert_eq!(curr["checkout"]["thread"], json!(thread), "{curr}");
        assert_eq!(curr["checkout"]["branch"], json!(branch), "{curr}");
        assert_eq!(curr["checkout"]["base"], "main", "{curr}");
        assert_eq!(curr["checkout"]["notified"], true, "{curr}");
        let (_, other, _) =
            get_json(&server, &bridge, "/api/repos/current?bridge=telegram&chat=chat7&repo=org/widget").await;
        assert_eq!(other["checkout"]["thread"], json!(thread), "{other}");
        assert_eq!(other["checkout"]["notified"], false, "{other}");

        // 2. The state names the head and the unpushed count the confirmation is bound to.
        let (_, state, _) =
            get_json(&server, &bridge, &format!("/api/repos/state?thread={thread}&intent=push")).await;
        let head1 = state["head"].as_str().unwrap().to_string();
        assert_eq!(head1, git_stdout(&wt, &["rev-parse", "HEAD"]).trim());
        assert_eq!(state["unpushed"], 1, "{state}");
        let stale = state["confirm"].as_str().unwrap().to_string();

        // 3. A commit made after the confirmation moves the branch: 409 `moved`, nothing pushed.
        commit("two\n").await;
        let (st, res, body) =
            post_json(&server, &bridge, "/api/repos/push", json!({ "thread": thread, "confirm": stale })).await;
        assert_eq!(st, StatusCode::CONFLICT, "{body}");
        assert_eq!(res["code"], "moved", "{body}");
        assert!(!git_stdout(&bare, &["show-ref"]).contains(&remote_ref));

        // 4. The refused confirmation was spent: a replay answers `expired`.
        let (st, res, body) =
            post_json(&server, &bridge, "/api/repos/push", json!({ "thread": thread, "confirm": stale })).await;
        assert_eq!(st, StatusCode::CONFLICT, "{body}");
        assert_eq!(res["code"], "expired", "{body}");

        // 5. Another caller's confirmation (the owner's session) is refused for the bridge.
        let forged = get_nonce(&server, &owner, &thread, "push").await;
        let (st, res, body) =
            post_json(&server, &bridge, "/api/repos/push", json!({ "thread": thread, "confirm": forged })).await;
        assert_eq!(st, StatusCode::CONFLICT, "{body}");
        assert_eq!(res["code"], "expired", "{body}");

        // 6. A confirmation older than its ten minutes is refused.
        let old = get_nonce(&server, &bridge, &thread, "push").await;
        {
            let mut nonces = server.chat_repos.nonces.lock().unwrap();
            let entry = nonces.get_mut(&old).unwrap();
            entry.issued_at = Instant::now().checked_sub(CONFIRM_TTL + Duration::from_secs(1)).unwrap();
        }
        let (st, res, body) =
            post_json(&server, &bridge, "/api/repos/push", json!({ "thread": thread, "confirm": old })).await;
        assert_eq!(st, StatusCode::CONFLICT, "{body}");
        assert_eq!(res["code"], "expired", "{body}");
        assert!(!git_stdout(&bare, &["show-ref"]).contains(&remote_ref));

        // 7. A fresh confirmation pushes exactly the commit it names.
        let (_, state, _) =
            get_json(&server, &bridge, &format!("/api/repos/state?thread={thread}&intent=push")).await;
        let head2 = state["head"].as_str().unwrap().to_string();
        assert_ne!(head1, head2);
        assert_eq!(state["unpushed"], 2, "{state}");
        let (st, _, body) = post_json(
            &server,
            &bridge,
            "/api/repos/push",
            json!({ "thread": thread, "confirm": state["confirm"] }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(git_stdout(&bare, &["rev-parse", &remote_ref]).trim(), head2);
        let (_, state, _) = get_json(&server, &bridge, &format!("/api/repos/state?thread={thread}")).await;
        assert_eq!(state["unpushed"], 0, "{state}");

        // 8. An open pull request from the branch into another base is not reused.
        forge.pulls.lock().unwrap().push(FakePull {
            number: 7,
            repo: "org/widget".into(),
            head_ref: branch.clone(),
            base_ref: "release".into(),
            title: "decoy".into(),
            mergeable: true,
            merged: false,
        });
        let pr_nonce = get_nonce(&server, &bridge, &thread, "pr").await;
        let (st, pr, body) =
            post_json(&server, &bridge, "/api/repos/pr", json!({ "thread": thread, "confirm": pr_nonce })).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_ne!(pr["number"], 7, "{body}");
        let pr_number = pr["number"].as_u64().unwrap();

        // 9. The merge names the confirmed commit to the forge (`head_commit_id`).
        forge.set_status(&head2, "success", 1);
        forge.set_mergeable(pr_number, true);
        let m_nonce = get_nonce(&server, &bridge, &thread, "merge").await;
        let (st, _, body) =
            post_json(&server, &bridge, "/api/repos/merge", json!({ "thread": thread, "confirm": m_nonce })).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let merge_path = format!("/api/v1/repos/org/widget/pulls/{pr_number}/merge");
        assert!(
            forge.requests.lock().unwrap().iter().any(|(method, path, body)| {
                method == "POST" && *path == merge_path && body["head_commit_id"] == json!(head2)
            }),
            "the merge did not pin the confirmed commit"
        );

        // 10. Switching the checkout to the default branch after a confirmation moves it.
        commit("three\n").await;
        let p_nonce = get_nonce(&server, &bridge, &thread, "push").await;
        let main_nonce = get_nonce(&server, &bridge, &thread, "main").await;
        let before = git_stdout(&bare, &["show-ref"]);
        let (st, _, body) =
            post_json(&server, &bridge, "/api/repos/main", json!({ "thread": thread, "confirm": main_nonce })).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let (st, res, body) =
            post_json(&server, &bridge, "/api/repos/push", json!({ "thread": thread, "confirm": p_nonce })).await;
        assert_eq!(st, StatusCode::CONFLICT, "{body}");
        assert_eq!(res["code"], "moved", "{body}");
        assert_eq!(git_stdout(&bare, &["show-ref"]), before);
    }

    #[tokio::test]
    async fn main_route_requires_allow_main_clean_tree_and_refuses_non_fast_forward_push() {
        let s = scratch("main-branch");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, _forge, _forge_task) = start_fake_forge_with_state(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "private": true,
                "archived": false,
                "mirror": false,
                "updated_at": "2015-10-20T12:00:00Z",
                "permissions": { "push": true },
                "clone_url": format!("file://{}", bare.display())
            }
        ]))
        .await;

        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            s.dir.join("user/.gitconfig"),
            "[user]\n\tname = owner\n\temail = owner@127.0.0.1\n",
        )
        .unwrap();
        let cookie = owner_cookie(&server).await;

        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let thread = open["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());

        // 1. Refused 403 unless in [chat_repos] allow_main, naming `ragon chat repos allow-main org/widget`.
        let nonce = get_nonce(&server, &cookie, &thread, "main").await;
        let (st, _, body) = post_json(
            &server,
            &cookie,
            "/api/repos/main",
            json!({ "thread": thread, "confirm": nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{body}");
        assert!(body.contains("ragon chat repos allow-main org/widget"), "{body}");

        // 2. Enable allow_main for org/widget; refuse while worktree has uncommitted changes.
        std::fs::write(
            server.config.user_config.as_ref().unwrap(),
            "[chat_repos]\nallow_main = [\"org/widget\"]\n",
        )
        .unwrap();
        std::fs::write(wt.join("dirty.txt"), "uncommitted\n").unwrap();
        let nonce = get_nonce(&server, &cookie, &thread, "main").await;
        let (st, _, body) = post_json(
            &server,
            &cookie,
            "/api/repos/main",
            json!({ "thread": thread, "confirm": nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT, "{body}");

        // 3. Clean worktree switches to main and records "main" in index.json.
        std::fs::remove_file(wt.join("dirty.txt")).unwrap();
        let nonce = get_nonce(&server, &cookie, &thread, "main").await;
        let (st, main_res, body) = post_json(
            &server,
            &cookie,
            "/api/repos/main",
            json!({ "thread": thread, "confirm": nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(main_res["branch"], "main");
        let records = load_index(&server.config.codex_home);
        assert_eq!(records[0].branch.as_deref(), Some("main"));

        // 4. Commit and push on main succeeds when fast-forward.
        std::fs::write(wt.join("on-main.txt"), "direct on main\n").unwrap();
        let c_nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let (st, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "commit on main", "confirm": c_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let p_nonce = get_nonce(&server, &cookie, &thread, "push").await;
        let (st, p_res, p_body) = post_json(
            &server,
            &cookie,
            "/api/repos/push",
            json!({ "thread": thread, "confirm": p_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{p_body}");
        assert_eq!(p_res["branch"], "main");
        assert_eq!(p_res["pushed"], 1);

        // 5. Advance main on bare origin from outside so a subsequent push on main is non-fast-forward.
        let seed_work = s.dir.join("seed-work").join("org_widget");
        git_sync(&seed_work, &["pull", "--rebase", "origin", "main"]);
        std::fs::write(seed_work.join("other-main.txt"), "desk push\n").unwrap();
        git_sync(&seed_work, &["add", "other-main.txt"]);
        git_sync(&seed_work, &["commit", "-m", "desk commit on main"]);
        git_sync(&seed_work, &["push", "origin", "main"]);

        std::fs::write(wt.join("phone-main-2.txt"), "phone push behind\n").unwrap();
        let c_nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let (st, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "second main commit", "confirm": c_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let p_nonce = get_nonce(&server, &cookie, &thread, "push").await;
        let (st, nf_res, nf_body) = post_json(
            &server,
            &cookie,
            "/api/repos/push",
            json!({ "thread": thread, "confirm": p_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_GATEWAY, "{nf_body}");
        assert!(
            nf_res["reason"].as_str().unwrap().contains("the forge's main moved; /update first"),
            "{nf_body}"
        );
    }

    #[test]
    fn repo_checkout_refuses_outside_dirs_and_symlinks_and_records_app_thread() {
        let s = scratch("repo-checkout-policy");
        let home = s.dir.join("codex-home");
        let chat_repos = root_dir(&home);
        let checkout = chat_repos.join("org_widget").join("deadbeef");
        let outside = s.dir.join("outside-repo");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let make_record = |thread: &str, dir: &Path| CheckoutRecord {
            thread: thread.to_string(),
            repo: "org/widget".to_string(),
            bridge: "signal".to_string(),
            chat: "note-to-self".to_string(),
            device: "signal-bridge".to_string(),
            dir: dir.to_string_lossy().into_owned(),
            branch: Some(format!("phone/{thread}")),
            base: "main".to_string(),
            app_threads: Vec::new(),
            read_only: false,
            created: 1_700_000_000,
            last_used: 1_700_000_000,
        };

        let symlink_escape = chat_repos.join("org_widget").join("feedface");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &symlink_escape).unwrap();

        save_index(
            &home,
            &[
                make_record("deadbeef", &checkout),
                make_record("bad00001", &outside),
                make_record("feedface", &symlink_escape),
            ],
        )
        .unwrap();

        // Valid checkout inside chat-repos/ that is in index.json passes.
        assert!(is_repo_checkout(&home, &checkout));
        // Unlisted directory inside chat-repos/ is refused.
        let unlisted = chat_repos.join("org_widget").join("cafebabe");
        std::fs::create_dir_all(&unlisted).unwrap();
        assert!(!is_repo_checkout(&home, &unlisted));
        // Directory outside chat-repos/ that is present in index.json is still refused.
        assert!(!is_repo_checkout(&home, &outside));
        // Symlink inside chat-repos/ pointing outside chat-repos/ is refused after canonicalisation.
        #[cfg(unix)]
        assert!(!is_repo_checkout(&home, &symlink_escape));

        // record_app_thread records app_thread on the matching checkout and refuses outside dirs.
        assert!(!is_repo_thread(&home, "thr-99"));
        assert!(!record_app_thread(&home, &outside, "thr-outside").unwrap());
        assert!(!is_repo_thread(&home, "thr-outside"));
        assert!(record_app_thread(&home, &checkout, "thr-99").unwrap());
        assert!(is_repo_thread(&home, "thr-99"));
        assert!(record_app_thread(&home, &checkout, "thr-100").unwrap());
        assert!(is_repo_thread(&home, "thr-99"));
        assert!(is_repo_thread(&home, "thr-100"));
        let loaded = load_index(&home);
        assert_eq!(loaded[0].app_threads, vec!["thr-99".to_string(), "thr-100".to_string()]);
    }

    #[tokio::test]
    async fn checkout_warning_clears_after_other_turn_finishes() {
        let s = scratch("live-checkout-warnings");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let repos_json = json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": false,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
                "html_url": "https://forge.example.invalid/forge/org/widget",
            }
        ]);
        let (forge_url, _forge_handle) = start_fake_forge(repos_json).await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        let cookie = owner_cookie(&server).await;

        // Open checkout 1 for signal:chat1
        let (_, open1, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "chat1" }),
        )
        .await;
        let thread1 = open1["thread"].as_str().unwrap().to_string();

        // Open checkout 2 for signal:chat2 (same repo org/widget, different checkout)
        let (_, open2, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "chat2" }),
        )
        .await;
        let thread2 = open2["thread"].as_str().unwrap().to_string();

        let params2 = json!({ "threadId": thread2 });
        server.observe_busy(2, "turn/started", Some(&params2));
        let rec = load_index(&server.config.codex_home).into_iter().find(|r| r.thread == thread1).unwrap();
        let watch = crate::repo_limits::RepoWatch::new(0, crate::repo_limits::RepoLimits::default());
        assert!(server.chat_repos.register_turn_watch(
            &rec, "turn-one", &thread1, 1, watch,
        ));
        let state_uri = format!("/api/repos/state?thread={thread1}");
        let (status, state, _) = get_json(&server, &cookie, &state_uri).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(state["warnings"].as_array().unwrap().len(), 1, "{state}");

        server.observe_busy(2, "turn/completed", Some(&params2));
        let (_, state, _) = get_json(&server, &cookie, &state_uri).await;
        assert_eq!(state["warnings"], json!([]), "{state}");

        let desk = s.dir.join("seed-work").join("org_widget");
        git_sync(&desk, &[
            "remote", "add", "forge", "https://FORGE.example.invalid/forge/org/widget.git/",
        ]);
        server.chat_repos.record_thread_place("desk-thread", desk);
        let desk_params = json!({ "threadId": "desk-thread" });
        server.observe_busy(3, "turn/started", Some(&desk_params));
        let (_, state, _) = get_json(&server, &cookie, &state_uri).await;
        assert!(state["warnings"].as_array().unwrap().iter().any(|w| {
            w.as_str().is_some_and(|w| w.contains("another checkout") && w.contains("branch main"))
        }), "{state}");
        server.observe_busy(3, "turn/completed", Some(&desk_params));
        let (_, state, _) = get_json(&server, &cookie, &state_uri).await;
        assert_eq!(state["warnings"], json!([]), "{state}");
    }

    #[tokio::test]
    async fn concurrency_warnings_for_same_checkout_and_other_checkout_block_nothing() {
        let s = scratch("concurrency-warnings");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let repos_json = json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": false,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]);
        let (forge_url, _forge_handle) = start_fake_forge(repos_json).await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            s.dir.join("user/.gitconfig"),
            "[user]\n\tname = owner\n\temail = owner@127.0.0.1\n",
        )
        .unwrap();
        let cookie = owner_cookie(&server).await;

        // Open checkout 1 for signal:chat1
        let (_, open1, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "chat1" }),
        )
        .await;
        let thread1 = open1["thread"].as_str().unwrap().to_string();
        let wt1 = PathBuf::from(open1["cwd"].as_str().unwrap());

        // Open checkout 2 for signal:chat2 (same repo org/widget, different checkout)
        let (_, open2, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "chat2" }),
        )
        .await;
        let thread2 = open2["thread"].as_str().unwrap().to_string();
        let branch2 = format!("phone/{thread2}");

        // Initially, no other turns running -> warnings empty.
        let (_, state1, _) = get_json(&server, &cookie, &format!("/api/repos/state?thread={thread1}")).await;
        assert_eq!(state1["warnings"].as_array().unwrap().len(), 0);

        // Mark thread2 running in other checkout:
        server.chat_repos.set_thread_running(&thread2, true);
        let (_, state1, _) = get_json(&server, &cookie, &format!("/api/repos/state?thread={thread1}")).await;
        let warnings = state1["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 1);
        let expected_other = format!(
            "org/widget is also being worked on in another checkout (branch {branch2}, running). Phone edits stay on phone/{thread1}."
        );
        assert_eq!(warnings[0].as_str().unwrap(), expected_other);

        // Mark another thread running in the same checkout:
        server.chat_repos.set_thread_running("desk-thread", true);
        server.chat_repos.record_thread_place("desk-thread", wt1.clone());
        let (_, state1, _) = get_json(&server, &cookie, &format!("/api/repos/state?thread={thread1}")).await;
        let warnings = state1["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 2);
        assert!(warnings.iter().any(|w| w.as_str() == Some("Another thread is running in this checkout.")));
        assert!(warnings.iter().any(|w| w.as_str() == Some(&expected_other)));

        // Enable allow_main and switch thread1 to main:
        std::fs::write(
            server.config.user_config.as_ref().unwrap(),
            "[chat_repos]\nallow_main = [\"org/widget\"]\n",
        )
        .unwrap();
        let nonce = get_nonce(&server, &cookie, &thread1, "main").await;
        let (st, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/main",
            json!({ "thread": thread1, "confirm": nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        // On main with concurrency warnings -> gains "Both may push main; /push refuses a non-fast-forward."
        let (_, state1, _) = get_json(&server, &cookie, &format!("/api/repos/state?thread={thread1}")).await;
        let warnings = state1["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 3);
        assert!(warnings.iter().any(|w| w.as_str() == Some("Both may push main; /push refuses a non-fast-forward.")));
    }

    #[tokio::test]
    async fn budget_80_notice_refusal_at_100_and_raise_until_midnight() {
        let s = scratch("budget-lifecycle");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let repos_json = json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": false,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]);
        let (forge_url, _forge_handle) = start_fake_forge(repos_json).await;
        let (server, probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            server.config.user_config.as_ref().unwrap(),
            "[chat_repos]\ntokens_per_day = 1000000\n",
        )
        .unwrap();

        // Fix clock to 2015-10-20 08:00 UTC with +02:00 offset (midnight at 22:00 UTC).
        let morning = 1_445_328_000u64;
        probe.set_now_secs(morning);
        probe.set_utc_offset(Some(7200));

        let cookie = owner_cookie(&server).await;
        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let thread = open["thread"].as_str().unwrap().to_string();
        let records = load_index(&server.config.codex_home);
        let record = records.iter().find(|r| r.thread == thread).unwrap().clone();

        // 1. Initially usage is 0, notices empty. First notification establishes baseline (0 charged).
        let (_, state, _) = get_json(&server, &cookie, &format!("/api/repos/state?thread={thread}")).await;
        assert_eq!(state["budget"]["used"], 0);
        assert_eq!(state["budget"]["limit"], 1_000_000);
        assert!(server.chat_repos.take_notices().is_empty());
        server.chat_repos.add_token_usage(&record, 1_000_000, 0);

        // 2. Add tokens up to 790,000 (< 80%). No notice.
        server.chat_repos.add_token_usage(&record, 1_000_000, 790_000);
        assert!(server.chat_repos.take_notices().is_empty());
        assert!(server.chat_repos.check_budget_before_turn(&record, 1_000_000).is_ok());

        // 3. Reach 800,000 (80%). Notice recorded once.
        server.chat_repos.add_token_usage(&record, 1_000_000, 800_000);
        let notices = server.chat_repos.take_notices();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].chat, "signal:c1");
        assert_eq!(notices[0].repo, "org/widget");
        assert_eq!(notices[0].kind, "budget80");

        // Further token usage does not re-fire 80% notice.
        server.chat_repos.add_token_usage(&record, 1_000_000, 850_000);
        assert!(server.chat_repos.take_notices().is_empty());

        // 4. Reach 1,000,000 (100%). Check before turn refuses.
        let exhausted = server.chat_repos.add_token_usage(&record, 1_000_000, 1_000_000);
        assert!(exhausted);
        let err = server.chat_repos.check_budget_before_turn(&record, 1_000_000).unwrap_err();
        assert_eq!(err, "today's model budget for this chat is used up; it resets at 00:00");

        // Git routes still work!
        let (st, state, _) = get_json(&server, &cookie, &format!("/api/repos/state?thread={thread}")).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(state["budget"]["used"], 1_000_000);

        // 5. POST /api/repos/budget raises budget until midnight.
        let b_nonce = get_nonce(&server, &cookie, &thread, "budget").await;
        let (st, b_res, body) = post_json(
            &server,
            &cookie,
            "/api/repos/budget",
            json!({ "thread": thread, "add": 500_000, "confirm": b_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(b_res["used"], 1_000_000);
        assert_eq!(b_res["limit"], 1_500_000);

        // Refusal is lifted!
        assert!(server.chat_repos.check_budget_before_turn(&record, 1_000_000).is_ok());

        // 6. After midnight, usage resets, raise is gone, limit is base 1,000,000.
        probe.set_now_secs(morning + 15 * 3600); // 23:00 UTC (01:00 next day)
        let (used, limit, _) = server.chat_repos.budget_snapshot(&record, 1_000_000);
        assert_eq!(used, 0);
        assert_eq!(limit, 1_000_000);
        assert!(server.chat_repos.check_budget_before_turn(&record, 1_000_000).is_ok());
    }

    #[tokio::test]
    async fn nights_turn_failure_with_benchmark_refusal_records_busy_notice() {
        let s = scratch("nights-busy");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let repos_json = json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": false,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]);
        let (forge_url, _forge_handle) = start_fake_forge(repos_json).await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url.clone()), true);
        let cookie = owner_cookie(&server).await;

        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let thread = open["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());
        server.chat_repos.record_app_thread(&server.config.codex_home, &wt, "app-thr-busy").unwrap();

        // Simulate a turn failing with the benchmark refusal marker.
        let failed_turn = json!({
            "threadId": "app-thr-busy",
            "turn": {
                "id": "turn-1",
                "status": "failed",
                "error": {
                    "message": "unexpected status 503 Service Unavailable: The model is running a benchmark (run-a, 37/100 done, about 9 h left). Try later or run `ragon-admin night pause`."
                }
            }
        });

        let (upstream_tx, _upstream_rx) = tokio::sync::mpsc::unbounded_channel();
        crate::relay::handle_notification_repo_limits(
            &server,
            &Arc::default(),
            "turn/completed",
            Some(&failed_turn),
            &upstream_tx,
        );

        let notices = server.chat_repos.take_notices();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].chat, "signal:c1");
        assert_eq!(notices[0].repo, "org/widget");
        assert_eq!(notices[0].kind, "busy");

        // Git routes keep working (diff, state).
        let (st, _, _) = get_json(&server, &cookie, &format!("/api/repos/state?thread={thread}")).await;
        assert_eq!(st, StatusCode::OK);
    }

    #[tokio::test]
    async fn relay_chat_work_turn_tool_bound_steers_then_interrupts() {
        let s = scratch("relay-bounds");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let repos_json = json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": false,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]);
        let (forge_url, _forge_handle) = start_fake_forge(repos_json).await;
        let (server, probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            server.config.user_config.as_ref().unwrap(),
            "[chat_repos]\nwork_tool_calls = 3\nwork_answer_seconds = 1800\nwork_command_seconds = 600\n",
        )
        .unwrap();

        probe.set_now_ms(1_000);
        let cookie = owner_cookie(&server).await;
        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());
        server.chat_repos.record_app_thread(&server.config.codex_home, &wt, "app-thr-work").unwrap();

        let shared = Arc::new(crate::relay::Shared::default());
        let (upstream_tx, mut upstream_rx) = tokio::sync::mpsc::unbounded_channel();

        // 1. Turn starts: RepoWatch is created.
        let turn_start_ev = json!({
            "threadId": "app-thr-work",
            "turn": { "id": "turn-bound-1" }
        });
        crate::relay::handle_notification_repo_limits(
            &server,
            &shared,
            "turn/started",
            Some(&turn_start_ev),
            &upstream_tx,
        );
        assert!(upstream_rx.try_recv().is_err());

        // 2. Feed 2 tool calls: below limit of 3, no steer sent.
        for i in 1..=2 {
            let item_ev = json!({
                "threadId": "app-thr-work",
                "item": { "id": format!("tool-{i}"), "type": "applyPatch" }
            });
            crate::relay::handle_notification_repo_limits(
                &server,
                &shared,
                "item/started",
                Some(&item_ev),
                &upstream_tx,
            );
        }
        assert!(upstream_rx.try_recv().is_err());

        // 3. 3rd tool call: hits work_tool_calls = 3 -> immediately sends turn/steer!
        let item3 = json!({
            "threadId": "app-thr-work",
            "item": { "id": "tool-3", "type": "applyPatch" }
        });
        crate::relay::handle_notification_repo_limits(
            &server,
            &shared,
            "item/started",
            Some(&item3),
            &upstream_tx,
        );
        let steer_msg = upstream_rx.try_recv().expect("expected turn/steer to upstream");
        let text = match steer_msg {
            tokio_tungstenite::tungstenite::Message::Text(t) => t.to_string(),
            _ => panic!("expected text message"),
        };
        let steer_val: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(steer_val["method"], "turn/steer");
        assert_eq!(steer_val["params"]["threadId"], "app-thr-work");
        assert_eq!(steer_val["params"]["expectedTurnId"], "turn-bound-1");
        assert_eq!(steer_val["params"]["input"][0]["text"], "Stop here and summarise what changed so far.");
        assert!(steer_val["id"].as_i64().unwrap() >= crate::relay::INTERNAL_REQUEST_ID_BASE);

        // Repeated checks during grace window send nothing further.
        crate::relay::check_repo_watches(&server, &shared, &upstream_tx);
        assert!(upstream_rx.try_recv().is_err());

        // 4. Advance clock by 60 s grace: check sends turn/interrupt!
        probe.set_now_ms(1_000 + 60_000);
        crate::relay::check_repo_watches(&server, &shared, &upstream_tx);
        let interrupt_msg = upstream_rx.try_recv().expect("expected turn/interrupt to upstream");
        let text = match interrupt_msg {
            tokio_tungstenite::tungstenite::Message::Text(t) => t.to_string(),
            _ => panic!("expected text message"),
        };
        let interrupt_val: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(interrupt_val["method"], "turn/interrupt");
        assert_eq!(interrupt_val["params"]["threadId"], "app-thr-work");
        assert_eq!(interrupt_val["params"]["turnId"], "turn-bound-1");
        assert!(interrupt_val["id"].as_i64().unwrap() >= crate::relay::INTERNAL_REQUEST_ID_BASE);

        // After interrupt, watch is done and no final turn is initiated.
        crate::relay::check_repo_watches(&server, &shared, &upstream_tx);
        assert!(upstream_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn relay_chat_work_turn_command_and_answer_bounds_steer_then_interrupt() {
        let s = scratch("relay-cmd-ans-bounds");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let repos_json = json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": false,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]);
        let (forge_url, _forge_handle) = start_fake_forge(repos_json).await;
        let (server, probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            server.config.user_config.as_ref().unwrap(),
            "[chat_repos]\nwork_command_seconds = 10\nwork_answer_seconds = 30\n",
        )
        .unwrap();

        probe.set_now_ms(0);
        let cookie = owner_cookie(&server).await;
        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());
        server.chat_repos.record_app_thread(&server.config.codex_home, &wt, "app-thr-cmd").unwrap();

        let shared = Arc::new(crate::relay::Shared::default());
        let (upstream_tx, mut upstream_rx) = tokio::sync::mpsc::unbounded_channel();

        // 1. Turn starts at t=0
        let turn_start_ev = json!({
            "threadId": "app-thr-cmd",
            "turn": { "id": "turn-cmd-1" }
        });
        crate::relay::handle_notification_repo_limits(
            &server,
            &shared,
            "turn/started",
            Some(&turn_start_ev),
            &upstream_tx,
        );

        // Start a command at t=5,000 ms.
        probe.set_now_ms(5_000);
        let cmd_start = json!({
            "threadId": "app-thr-cmd",
            "item": { "id": "cmd-hung", "type": "commandExecution" }
        });
        crate::relay::handle_notification_repo_limits(
            &server,
            &shared,
            "item/started",
            Some(&cmd_start),
            &upstream_tx,
        );
        assert!(upstream_rx.try_recv().is_err());

        // Advance to t=15,000 ms (10 s of command): triggers Steer.
        probe.set_now_ms(15_000);
        crate::relay::check_repo_watches(&server, &shared, &upstream_tx);
        let steer_msg = upstream_rx.try_recv().expect("expected turn/steer on command bound");
        let text = match steer_msg {
            tokio_tungstenite::tungstenite::Message::Text(t) => t.to_string(),
            _ => panic!("expected text message"),
        };
        let steer_val: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(steer_val["method"], "turn/steer");

        // Advance 60 s grace to t=75,000 ms: triggers Interrupt.
        probe.set_now_ms(75_000);
        crate::relay::check_repo_watches(&server, &shared, &upstream_tx);
        let int_msg = upstream_rx.try_recv().expect("expected turn/interrupt on command bound");
        let text = match int_msg {
            tokio_tungstenite::tungstenite::Message::Text(t) => t.to_string(),
            _ => panic!("expected text message"),
        };
        let int_val: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(int_val["method"], "turn/interrupt");

        // Complete the first turn.
        let turn_end_ev = json!({
            "threadId": "app-thr-cmd",
            "turn": { "id": "turn-cmd-1", "status": "completed" }
        });
        crate::relay::handle_notification_repo_limits(
            &server,
            &shared,
            "turn/completed",
            Some(&turn_end_ev),
            &upstream_tx,
        );

        // 2. Answer-time bound test: start turn 2 at t=100,000 ms.
        probe.set_now_ms(100_000);
        let turn2_start_ev = json!({
            "threadId": "app-thr-cmd",
            "turn": { "id": "turn-ans-2" }
        });
        crate::relay::handle_notification_repo_limits(
            &server,
            &shared,
            "turn/started",
            Some(&turn2_start_ev),
            &upstream_tx,
        );

        // Advance 30 s (work_answer_seconds = 30) to t=130,000 ms: triggers Steer.
        probe.set_now_ms(130_000);
        crate::relay::check_repo_watches(&server, &shared, &upstream_tx);
        let steer_msg = upstream_rx.try_recv().expect("expected turn/steer on answer bound");
        let text = match steer_msg {
            tokio_tungstenite::tungstenite::Message::Text(t) => t.to_string(),
            _ => panic!("expected text message"),
        };
        let steer_val: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(steer_val["method"], "turn/steer");
        assert_eq!(steer_val["params"]["expectedTurnId"], "turn-ans-2");

        // Advance 60 s grace to t=190,000 ms: triggers Interrupt.
        probe.set_now_ms(190_000);
        crate::relay::check_repo_watches(&server, &shared, &upstream_tx);
        let int_msg = upstream_rx.try_recv().expect("expected turn/interrupt on answer bound");
        let text = match int_msg {
            tokio_tungstenite::tungstenite::Message::Text(t) => t.to_string(),
            _ => panic!("expected text message"),
        };
        let int_val: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(int_val["method"], "turn/interrupt");
        assert_eq!(int_val["params"]["turnId"], "turn-ans-2");
    }

    #[tokio::test]
    async fn fork_of_repo_thread_and_legacy_app_thread_field_are_recorded_and_bounded() {
        let s = scratch("fork-and-legacy");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, _forge_handle) = start_fake_forge(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": false,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]))
        .await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            server.config.user_config.as_ref().unwrap(),
            "[chat_repos]\nwork_tool_calls = 1\n",
        )
        .unwrap();
        let cookie = owner_cookie(&server).await;

        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());
        let wt_str = wt.to_string_lossy().into_owned();

        // Write a legacy index.json entry with only `"app_thread": "legacy-thr-1"`.
        let legacy_idx = json!([
            {
                "thread": open["thread"],
                "repo": "org/widget",
                "bridge": "signal",
                "chat": "c1",
                "device": "owner",
                "dir": wt_str,
                "branch": open["branch"],
                "base": "main",
                "app_thread": "legacy-thr-1",
                "read_only": false,
                "created": 1_700_000_000u64,
                "last_used": 1_700_000_000u64,
            }
        ]);
        std::fs::write(
            index_path(&server.config.codex_home),
            serde_json::to_string_pretty(&legacy_idx).unwrap(),
        )
        .unwrap();

        let loaded = load_index(&server.config.codex_home);
        assert_eq!(loaded[0].app_threads, vec!["legacy-thr-1".to_string()]);
        assert!(is_repo_thread(&server.config.codex_home, "legacy-thr-1"));

        // Deliver a fork response for a fork of `legacy-thr-1` and verify `forked-thr-2` is appended
        // to `app_threads` and gets per-turn bounds.
        let shared = Arc::new(crate::relay::Shared::default());
        shared
            .repo_openers
            .lock()
            .unwrap()
            .insert("77".to_string(), wt.clone());
        let (out_tx, _out_rx) = tokio::sync::mpsc::unbounded_channel();
        let (upstream_tx, mut upstream_rx) = tokio::sync::mpsc::unbounded_channel();
        let fork_resp = json!({
            "id": 77,
            "result": {
                "thread": {
                    "id": "forked-thr-2",
                    "cwd": wt_str,
                }
            }
        })
        .to_string();
        crate::relay::deliver(&server, &shared, &out_tx, shared.tab_id, &fork_resp, &upstream_tx);

        let updated = load_index(&server.config.codex_home);
        assert_eq!(
            updated[0].app_threads,
            vec!["legacy-thr-1".to_string(), "forked-thr-2".to_string()]
        );

        // Start a turn on `forked-thr-2` and feed 1 tool call -> steered immediately!
        crate::relay::handle_notification_repo_limits(
            &server,
            &shared,
            "turn/started",
            Some(&json!({ "threadId": "forked-thr-2", "turn": { "id": "turn-fork-1" } })),
            &upstream_tx,
        );
        crate::relay::handle_notification_repo_limits(
            &server,
            &shared,
            "item/started",
            Some(&json!({ "threadId": "forked-thr-2", "item": { "id": "t1", "type": "applyPatch" } })),
            &upstream_tx,
        );
        let steer_msg = upstream_rx.try_recv().expect("expected turn/steer on forked repo thread");
        let tokio_tungstenite::tungstenite::Message::Text(text) = steer_msg else {
            panic!("expected text")
        };
        let steer_val: Value = serde_json::from_str(text.as_str()).unwrap();
        assert_eq!(steer_val["method"], "turn/steer");
        assert_eq!(steer_val["params"]["threadId"], "forked-thr-2");
    }

    #[tokio::test]
    async fn untracked_line_count_skips_symlinks_and_caps_over_8_mib_as_null() {
        let s = scratch("untracked-bounds");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, _forge_handle) = start_fake_forge(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": false,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]))
        .await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        let cookie = owner_cookie(&server).await;

        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let thread = open["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());

        std::fs::write(wt.join("small.txt"), "one\ntwo\nthree\n").unwrap();
        let big = std::fs::File::create(wt.join("over8m.bin")).unwrap();
        big.set_len(MAX_UNTRACKED_STAT_BYTES + 1).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/dev/zero", wt.join("zero-link")).unwrap();

        let (st, state, body) = get_json(&server, &cookie, &format!("/api/repos/state?thread={thread}")).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let uncommitted = state["uncommitted"].as_array().unwrap();
        let small = uncommitted.iter().find(|e| e["path"] == "small.txt").unwrap();
        assert_eq!(small["added"], json!(3));
        let over = uncommitted.iter().find(|e| e["path"] == "over8m.bin").unwrap();
        assert!(over["added"].is_null(), "expected null line count for >8 MiB file: {over}");
        #[cfg(unix)]
        {
            let link = uncommitted.iter().find(|e| e["path"] == "zero-link").unwrap();
            assert!(link["added"].is_null(), "expected null line count for symlink: {link}");
        }
    }

    #[tokio::test]
    async fn anonymity_scans_merge_commits_binary_files_and_refuses_on_scan_error() {
        let s = scratch("anon-merge-bin-err");
        let pub_bare = make_bare_repo(&s.dir, "org/pubrepo");
        let (forge_url, _forge_handle) = start_fake_forge(json!([
            {
                "full_name": "org/pubrepo",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": false,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", pub_bare.display()),
            }
        ]))
        .await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            s.dir.join("user/.gitconfig"),
            "[user]\n\tname = owner\n\temail = owner@127.0.0.1\n",
        )
        .unwrap();
        let denylist_path = s.dir.join("user/.config/dreamference/anonymity-denylist.txt");
        std::fs::write(&denylist_path, "box-sentinel-merge\nbox-sentinel-bin\n").unwrap();
        let cookie = owner_cookie(&server).await;

        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/pubrepo", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let thread = open["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());

        // (a) Conflicted merge commit containing a denylisted string is caught by diff-tree -m.
        let seed_pub = s.dir.join("seed-work").join("org_pubrepo");
        std::fs::write(seed_pub.join("README.md"), "# Demo\nupstream line\n").unwrap();
        git_sync(&seed_pub, &["add", "README.md"]);
        git_sync(&seed_pub, &["commit", "-m", "upstream edit"]);
        git_sync(&seed_pub, &["push", "origin", "main"]);

        std::fs::write(wt.join("README.md"), "# Demo\nlocal branch line\n").unwrap();
        let c_nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let (st, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "local edit", "confirm": c_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let u_nonce = get_nonce(&server, &cookie, &thread, "update").await;
        let (st, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/update",
            json!({ "thread": thread, "confirm": u_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT);

        // Resolve conflict by introducing `box-sentinel-merge` in the merge commit itself.
        std::fs::write(wt.join("README.md"), "# Demo\nmerged with box-sentinel-merge\n").unwrap();
        git_sync(&wt, &["add", "--", "README.md"]);
        let c_nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let (st, _, body) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "resolve merge", "confirm": c_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");

        let p_nonce = get_nonce(&server, &cookie, &thread, "push").await;
        let (st, res, body) = post_json(
            &server,
            &cookie,
            "/api/repos/push",
            json!({ "thread": thread, "confirm": p_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(res["refused"], "anonymity");
        assert!(!body.contains("box-sentinel-merge"), "{body}");

        // (b) Binary / `-diff` file containing a denylisted string is caught by `--text`.
        git_sync(&wt, &["reset", "--hard", "refs/remotes/origin/main"]);
        std::fs::write(wt.join(".gitattributes"), "*.dat -diff\n").unwrap();
        std::fs::write(wt.join("payload.dat"), b"BIN\x00box-sentinel-bin\n").unwrap();
        let c_nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let (st, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "add binary", "confirm": c_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let p_nonce = get_nonce(&server, &cookie, &thread, "push").await;
        let (st, res, body) = post_json(
            &server,
            &cookie,
            "/api/repos/push",
            json!({ "thread": thread, "confirm": p_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(res["refused"], "anonymity");
        assert!(!body.contains("box-sentinel-bin"), "{body}");

        // (e) An unreadable denylist (e.g. a directory at the denylist path) refuses the push.
        git_sync(&wt, &["reset", "--hard", "refs/remotes/origin/main"]);
        std::fs::write(wt.join("clean.txt"), "clean line\n").unwrap();
        let c_nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let (st, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "clean commit", "confirm": c_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        std::fs::remove_file(&denylist_path).unwrap();
        std::fs::create_dir_all(&denylist_path).unwrap();
        let p_nonce = get_nonce(&server, &cookie, &thread, "push").await;
        let (st, res, body) = post_json(
            &server,
            &cookie,
            "/api/repos/push",
            json!({ "thread": thread, "confirm": p_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(res["refused"], "anonymity");
        assert!(
            body.contains("the anonymity check could not run"),
            "expected scan error refusal: {body}"
        );
    }

    #[tokio::test]
    async fn concurrent_opens_and_record_app_thread_preserve_all_index_updates() {
        let s = scratch("concurrent-index");
        let bare_a = make_bare_repo(&s.dir, "org/alpha");
        let bare_b = make_bare_repo(&s.dir, "org/beta");
        let bare_c = make_bare_repo(&s.dir, "org/gamma");
        let (forge_url, _forge_handle) = start_fake_forge(json!([
            {
                "full_name": "org/alpha",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": false,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare_a.display()),
            },
            {
                "full_name": "org/beta",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": false,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare_b.display()),
            },
            {
                "full_name": "org/gamma",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": false,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare_c.display()),
            }
        ]))
        .await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        let cookie = owner_cookie(&server).await;

        // Open org/alpha first so we can call record_app_thread on it concurrently with opening
        // org/beta and org/gamma.
        let (st, open_a, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/alpha", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let wt_a = PathBuf::from(open_a["cwd"].as_str().unwrap());

        let srv_b = server.clone();
        let ck_b = cookie.clone();
        let srv_c = server.clone();
        let ck_c = cookie.clone();
        let srv_rec = server.clone();
        let wt_a_clone = wt_a.clone();

        let (res_b, res_c, rec_ok) = tokio::join!(
            async move {
                post_json(
                    &srv_b,
                    &ck_b,
                    "/api/repos/open",
                    json!({ "repo": "org/beta", "bridge": "signal", "chat": "c2" }),
                )
                .await
            },
            async move {
                post_json(
                    &srv_c,
                    &ck_c,
                    "/api/repos/open",
                    json!({ "repo": "org/gamma", "bridge": "signal", "chat": "c3" }),
                )
                .await
            },
            async move {
                srv_rec
                    .chat_repos
                    .record_app_thread(&srv_rec.config.codex_home, &wt_a_clone, "app-alpha-1")
                    .unwrap()
            }
        );

        assert_eq!(res_b.0, StatusCode::OK);
        assert_eq!(res_c.0, StatusCode::OK);
        assert!(rec_ok);

        let records = load_index(&server.config.codex_home);
        assert_eq!(records.len(), 3);
        assert!(records.iter().any(|r| r.repo == "org/alpha" && r.app_threads == vec!["app-alpha-1".to_string()]));
        assert!(records.iter().any(|r| r.repo == "org/beta"));
        assert!(records.iter().any(|r| r.repo == "org/gamma"));
    }

    /// The home of a node with `org/first` opened by chat `c1`, and `org/second` in its forge.
    async fn node_with_a_checkout(s: &Scratch) -> (Arc<Server>, String, Value) {
        let entries: Vec<Value> = ["org/first", "org/second"]
            .iter()
            .map(|name| {
                json!({
                    "full_name": name,
                    "default_branch": "main",
                    "updated_at": "2015-10-20T10:00:00Z",
                    "private": false,
                    "archived": false,
                    "mirror": false,
                    "permissions": { "pull": true, "push": true, "admin": true },
                    "clone_url": format!("file://{}", make_bare_repo(&s.dir, name).display()),
                })
            })
            .collect();
        let (forge_url, _forge_handle) = start_fake_forge(Value::Array(entries)).await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        let cookie = owner_cookie(&server).await;
        let request = json!({ "repo": "org/first", "bridge": "signal", "chat": "c1" });
        let (st, first, body) = post_json(&server, &cookie, "/api/repos/open", request).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        (server, cookie, first)
    }

    /// The worktrees of `org/second` under the node's checkout root.
    fn second_worktrees(server: &Server) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(root_dir(&server.config.codex_home).join("org/second")) else {
            return Vec::new();
        };
        entries.map(|e| e.unwrap().path()).filter(|p| !p.ends_with("base.git")).collect()
    }

    /// Damaged forms of the index `good`: not text, not JSON, cut short, no list, one bad record.
    fn damaged_indexes(good: &[u8]) -> Vec<(&'static str, Vec<u8>)> {
        let mut one_bad: Value = serde_json::from_slice(good).unwrap();
        let mut bad = one_bad[0].clone();
        bad.as_object_mut().unwrap().remove("base");
        one_bad.as_array_mut().unwrap().push(bad);
        vec![
            ("not text", [good, b"\xff"].concat()),
            ("empty", Vec::new()),
            ("cut short", good[..good.len() / 2].to_vec()),
            ("no list", b"{}".to_vec()),
            ("one bad record", serde_json::to_vec(&one_bad).unwrap()),
        ]
    }

    /// The app-server's answer about each thread: the wire shape of `thread/read` and `thread/list`.
    fn app_thread(id: &str, cwd: &str, status: &str, updated_at: u64) -> Value {
        let status = if status == "active" { json!({ "type": status, "activeFlags": [] }) } else { json!({ "type": status }) };
        json!({ "id": id, "cwd": cwd, "status": status, "updatedAt": updated_at })
    }

    /// An app-server that knows the threads in `threads`, for any number of connections.
    fn app_server_with(server: &Server, threads: Arc<Mutex<Vec<Value>>>) -> tokio::task::JoinHandle<()> {
        use futures::SinkExt;
        use futures::StreamExt;
        use tokio_tungstenite::tungstenite::Message;

        let listener = crate::app_server::TestListener::bind(&server.config.socket).unwrap();
        tokio::spawn(async move {
            while let Ok(stream) = listener.accept().await {
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else { continue };
                while let Some(Ok(Message::Text(text))) = ws.next().await {
                    let request: Value = serde_json::from_str(text.as_str()).unwrap();
                    let Some(id) = request.get("id").cloned() else { continue };
                    let params = &request["params"];
                    let known = threads.lock().unwrap().clone();
                    let answer = match request["method"].as_str().unwrap() {
                        "thread/read" => match known.iter().find(|t| t["id"] == params["threadId"]) {
                            Some(thread) => json!({ "id": id, "result": { "thread": thread } }),
                            None => json!({ "id": id, "error": { "code": -32600, "message": "no such thread" } }),
                        },
                        "thread/list" => {
                            let cwds = params["cwd"].as_array().unwrap();
                            let data: Vec<&Value> =
                                known.iter().filter(|t| params["archived"] != true && cwds.contains(&t["cwd"])).collect();
                            json!({ "id": id, "result": { "data": data, "nextCursor": null } })
                        }
                        _ => json!({ "id": id, "result": {} }),
                    };
                    if ws.send(Message::Text(answer.to_string().into())).await.is_err() {
                        break;
                    }
                }
            }
        })
    }

    /// #6059, CHAT_REPOS §3.4: at the cap, a checkout whose chats have rested for `idle_days` and
    /// whose clean branch is on the forge gives its place to the next one, and its chat gets it back
    /// on the same branch. One that is in use, changed or unpublished, that holds files git ignores,
    /// or whose chats cannot be read, keeps its folder and its place.
    #[tokio::test]
    async fn refs_for_pruning_only_release_old_clean_published_checkouts() {
        const DAY: u64 = 86_400;
        let s = scratch("release-idle");
        let (server, cookie, first) = node_with_a_checkout(&s).await;
        let home = server.config.codex_home.clone();
        let config = server.config.user_config.clone().unwrap();
        std::fs::write(&config, "[chat_repos]\nmax_checkouts = 1\nidle_days = 14\n").unwrap();
        let cwd = first["cwd"].as_str().unwrap().to_string();
        let dir = PathBuf::from(&cwd);
        let thread = first["thread"].as_str().unwrap().to_string();
        let branch = first["branch"].as_str().unwrap().to_string();
        assert!(server.chat_repos.record_app_thread(&home, &dir, "app-1").unwrap());

        git_sync(&dir, &["config", "user.email", "dev@127.0.0.1"]);
        git_sync(&dir, &["config", "user.name", "dev"]);
        std::fs::write(dir.join("work.txt"), "work\n").unwrap();
        std::fs::write(dir.join(".gitignore"), ".env\n").unwrap();
        git_sync(&dir, &["add", "work.txt", ".gitignore"]);
        git_sync(&dir, &["commit", "-m", "work"]);
        let work = git_stdout(&dir, &["rev-parse", "HEAD"]);

        let start = now_secs();
        let probe = StubProbe::new(500 * GB, false);
        server.chat_repos.set_probe(probe.clone());
        let second = json!({ "repo": "org/second", "bridge": "signal", "chat": "c2" });
        let listed_checkouts = async |repo: &str| {
            let (st, listed, body) = get_json(&server, &cookie, "/api/repos").await;
            assert_eq!(st, StatusCode::OK, "{body}");
            listed.as_array().unwrap().iter().find(|entry| entry["repo"] == repo).unwrap()["checkouts"].clone()
        };
        let kept = async |why: &str| {
            let (st, _, body) = post_json(&server, &cookie, "/api/repos/open", second.clone()).await;
            assert_eq!(st, StatusCode::CONFLICT, "{why}: {body}");
            assert!(body.contains("Maximum checkouts (1) reached"), "{why}: {body}");
            assert!(dir.join("work.txt").exists(), "{why}: the checkout is gone");
            assert_eq!(second_worktrees(&server), Vec::<PathBuf>::new(), "{why}");
        };

        let idle = app_thread("app-1", &cwd, "notLoaded", start);
        let threads = Arc::new(Mutex::new(vec![idle.clone()]));
        probe.set_now_secs(start + 15 * DAY);
        kept("no app-server says what its chats do").await;
        let _app_server = app_server_with(&server, threads.clone());
        kept("its commit is not on the forge").await;
        git_sync(&dir, &["push", "origin", &format!("HEAD:refs/heads/{branch}")]);

        probe.set_now_secs(start + 13 * DAY);
        kept("it was used 13 days ago").await;
        probe.set_now_secs(start + 15 * DAY);
        for (why, known) in [
            ("a turn runs in its chat", vec![app_thread("app-1", &cwd, "active", start)]),
            ("its chat is open", vec![app_thread("app-1", &cwd, "idle", start)]),
            ("its chat was used yesterday", vec![app_thread("app-1", &cwd, "notLoaded", start + 14 * DAY)]),
            ("its chat cannot be read", vec![]),
            ("a chat nobody linked runs in it", vec![idle.clone(), app_thread("app-2", &cwd, "active", start)]),
        ] {
            *threads.lock().unwrap() = known;
            kept(why).await;
        }
        *threads.lock().unwrap() = vec![idle];

        std::fs::write(dir.join("README.md"), "changed\n").unwrap();
        kept("a file is changed").await;
        git_sync(&dir, &["checkout", "--", "README.md"]);
        std::fs::write(dir.join("new.txt"), "new\n").unwrap();
        git_sync(&dir, &["config", "status.showUntrackedFiles", "no"]);
        kept("a file is new, and git is told not to say so").await;
        std::fs::remove_file(dir.join("new.txt")).unwrap();
        std::fs::write(dir.join(".env"), "KEY=1\n").unwrap();
        kept("#6059: a file git ignores is in it").await;
        assert_eq!(listed_checkouts("org/first").await, json!([thread]));
        std::fs::remove_file(dir.join(".env")).unwrap();
        git_sync(&dir, &["checkout", "--detach"]);
        kept("it is not on its branch").await;
        git_sync(&dir, &["checkout", &branch]);

        let (st, opened, body) = post_json(&server, &cookie, "/api/repos/open", second.clone()).await;
        assert_eq!(st, StatusCode::OK, "#6059: the idle checkout kept its place: {body}");
        assert!(!dir.exists(), "the idle checkout's folder is still there");
        assert!(Path::new(opened["cwd"].as_str().unwrap()).exists());

        // Its chat keeps its record; until the repository is open again nothing runs without the checkout.
        let record = load_index(&home).into_iter().find(|r| r.thread == thread).expect("the released checkout's record");
        assert_eq!((record.app_threads, record.branch.as_deref()), (vec!["app-1".to_string()], Some(branch.as_str())));
        let ask_root = server.ask_root();
        let prompts = crate::ask::MessagePrompts {
            root: &ask_root,
            composed: None,
            created: Mutex::new(None),
            airgapped_on: false,
            thread_folder: None,
        }
        .with_bridge(false);
        let refused = crate::policy::PromptSource::checked_thread_cwd(&prompts, "app-1").unwrap_err();
        assert!(refused.contains("org/first"), "{refused}");

        assert_eq!(listed_checkouts("org/first").await, json!([]), "#6059: the released checkout is still listed as open");
        assert_eq!(listed_checkouts("org/second").await, json!([opened["thread"]]));

        // The place is taken: the reopen waits for one, then finds the same branch and folder.
        probe.set_now_secs(start + DAY);
        let again = json!({ "repo": "org/first", "bridge": "signal", "chat": "c1", "thread": thread });
        let (st, _, body) = post_json(&server, &cookie, "/api/repos/open", again.clone()).await;
        assert_eq!(st, StatusCode::CONFLICT, "{body}");
        assert!(!dir.exists());
        std::fs::write(&config, "[chat_repos]\nmax_checkouts = 2\nidle_days = 14\n").unwrap();
        let (st, back, body) = post_json(&server, &cookie, "/api/repos/open", again).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!((back["cwd"].as_str(), back["branch"].as_str()), (Some(cwd.as_str()), Some(branch.as_str())));
        assert_eq!(git_stdout(&dir, &["rev-parse", "HEAD"]), work);
        assert_eq!(listed_checkouts("org/first").await, json!([thread]));
        assert_eq!(crate::policy::PromptSource::checked_thread_cwd(&prompts, "app-1"), Ok(Some(cwd)));
    }

    /// Bug #4791: opening a repository saved its own record over an index it could not read.
    #[tokio::test]
    async fn an_index_that_cannot_be_read_is_never_saved_over_by_an_open() {
        let s = scratch("index-damaged");
        let (server, cookie, first) = node_with_a_checkout(&s).await;
        let index = index_path(&server.config.codex_home);
        let good = std::fs::read(&index).unwrap();
        let second = json!({ "repo": "org/second", "bridge": "signal", "chat": "c2" });
        let again = json!({ "repo": "org/first", "bridge": "signal", "chat": "c1", "thread": first["thread"] });
        for (what, bytes) in damaged_indexes(&good) {
            std::fs::write(&index, &bytes).unwrap();
            for request in [&second, &again] {
                let (st, _, body) = post_json(&server, &cookie, "/api/repos/open", request.clone()).await;
                assert_eq!(std::fs::read(&index).unwrap(), bytes, "{what}: the index was saved over");
                assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "{what}: {body}");
                assert!(body.contains("chat-repos/index.json"), "{what}: {body}");
            }
            assert_eq!(second_worktrees(&server), Vec::<PathBuf>::new(), "{what}");
        }
        std::fs::write(&index, &good).unwrap();
        for request in [second, again] {
            let (st, _, body) = post_json(&server, &cookie, "/api/repos/open", request).await;
            assert_eq!(st, StatusCode::OK, "{body}");
        }
        assert_eq!(load_index(&server.config.codex_home).len(), 2);
    }

    /// The steps of bug #4791: the read permission is gone, the folder can still be written.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_index_without_read_permission_keeps_its_checkouts() {
        use std::os::unix::fs::PermissionsExt;
        let s = scratch("index-unreadable");
        let (server, cookie, first) = node_with_a_checkout(&s).await;
        let index = index_path(&server.config.codex_home);
        let good = std::fs::read(&index).unwrap();
        std::fs::set_permissions(&index, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&index).is_ok() {
            return; // root reads it all the same
        }
        let second = json!({ "repo": "org/second", "bridge": "signal", "chat": "c2" });
        let (st, _, body) = post_json(&server, &cookie, "/api/repos/open", second).await;
        std::fs::set_permissions(&index, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(std::fs::read(&index).unwrap(), good, "the index was saved over");
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        let again = json!({ "repo": "org/first", "bridge": "signal", "chat": "c1", "thread": first["thread"] });
        let (st, reopened, body) = post_json(&server, &cookie, "/api/repos/open", again).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(reopened["cwd"], first["cwd"]);
    }

    /// A probe that damages the index when the request runs this git command: after the request's
    /// first read of the index and before the one it saves back.
    struct DamagingProbe(PathBuf, &'static str);

    impl HostProbe for DamagingProbe {
        fn free_bytes(&self, _path: &Path) -> Result<u64, String> {
            Ok(500 * GB)
        }

        fn swe_night_running(&self) -> bool {
            false
        }

        fn git_timeout(&self, subcommand: &str) -> Duration {
            if subcommand == self.1 {
                std::fs::write(&self.0, b"\xff").unwrap();
            }
            Duration::from_secs(60)
        }
    }

    #[tokio::test]
    async fn an_index_damaged_during_an_open_is_kept_and_the_new_worktree_removed() {
        let s = scratch("index-damaged-late");
        let (server, cookie, _) = node_with_a_checkout(&s).await;
        let index = index_path(&server.config.codex_home);
        server.chat_repos.set_probe(Arc::new(DamagingProbe(index.clone(), "clone")));
        let second = json!({ "repo": "org/second", "bridge": "signal", "chat": "c2" });
        let (st, _, body) = post_json(&server, &cookie, "/api/repos/open", second).await;
        assert_eq!(std::fs::read(&index).unwrap(), b"\xff", "the index was saved over");
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_eq!(second_worktrees(&server), Vec::<PathBuf>::new());
        let base_git = root_dir(&server.config.codex_home).join("org/second/base.git");
        assert_eq!(git_stdout(&base_git, &["branch", "--list", "phone/*"]).trim(), "");
    }

    #[cfg(target_os = "linux")]
    struct SlowOpenProbe;

    #[cfg(target_os = "linux")]
    impl HostProbe for SlowOpenProbe {
        fn free_bytes(&self, _path: &Path) -> Result<u64, String> {
            Ok(500 * GB)
        }

        fn swe_night_running(&self) -> bool {
            false
        }

        fn git_timeout(&self, subcommand: &str) -> Duration {
            if subcommand == "clone" {
                // Model a clone delayed past the old 10-second test deadline.
                std::thread::sleep(Duration::from_secs(11));
            }
            SystemHostProbe.git_timeout(subcommand)
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_index_save_error_removes_the_unpublished_checkout() {
        use std::io::Write;
        use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};

        let s = scratch("index-save-error");
        let (server, cookie, _) = node_with_a_checkout(&s).await;
        server.chat_repos.set_probe(Arc::new(SlowOpenProbe));
        let index = index_path(&server.config.codex_home);
        let good = std::fs::read(&index).unwrap();
        let guard = server.chat_repos.index_lock.lock().await;
        let mut open = Box::pin(post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/second", "bridge": "signal", "chat": "c2" }),
        ));
        tokio::select! {
            result = &mut open => panic!("open finished before attempting to save: {result:?}"),
            // The fixture's 11-second clone delay exceeds the old 10-second
            // wait before Git can create the checkout. Use Git's local-operation
            // budget for this observation so the delay still leaves time for Git.
            result = tokio::time::timeout(GIT_LOCAL_TIMEOUT, async {
                while second_worktrees(&server).is_empty() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }) => result.expect("open did not create its new worktree"),
        }

        // The last index read gets the old bytes. Before it sees EOF, the pipe's path
        // becomes a directory, so the real atomic rename cannot publish the new index.
        let saved = index.with_extension("before-save");
        std::fs::rename(&index, &saved).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(&index).status().unwrap().success());
        let target = index.clone();
        let bytes = good.clone();
        let writer = std::thread::spawn(move || {
            let mut pipe = std::fs::OpenOptions::new().write(true).open(&target).unwrap();
            std::fs::remove_file(&target).unwrap();
            std::fs::create_dir(&target).unwrap();
            pipe.write_all(&bytes).unwrap();
        });
        drop(guard);
        let (status, response, body) = open.await;
        // If a regression returns before reading the index, release and join the fixture too.
        let _fallback_reader = index.symlink_metadata().ok().filter(|m| m.file_type().is_fifo()).map(|_| {
            std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&index).unwrap()
        });
        writer.join().unwrap();
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_eq!(response["error"], std::io::Error::from_raw_os_error(libc::EISDIR).to_string());
        assert_eq!(std::fs::read(&saved).unwrap(), good);

        let base_git = root_dir(&server.config.codex_home).join("org/second/base.git");
        let branches = git_stdout(&base_git, &["branch", "--list", "phone/*"]);
        let worktrees = second_worktrees(&server);
        assert!(worktrees.is_empty() && branches.is_empty(), "failed open left worktrees {worktrees:?} and branches {branches:?}");
    }

    #[tokio::test]
    async fn an_index_damaged_during_a_switch_to_main_is_kept() {
        let s = scratch("index-damaged-main");
        let (server, cookie, first) = node_with_a_checkout(&s).await;
        std::fs::write(server.config.user_config.as_ref().unwrap(), "[chat_repos]\nallow_main = [\"org/first\"]\n").unwrap();
        let index = index_path(&server.config.codex_home);
        let thread = first["thread"].as_str().unwrap();
        let old_branch = first["branch"].as_str().unwrap();
        let wt_dir = PathBuf::from(first["cwd"].as_str().unwrap());
        let nonce = get_nonce(&server, &cookie, thread, "main").await;
        server.chat_repos.set_probe(Arc::new(DamagingProbe(index.clone(), "checkout")));
        let request = json!({ "thread": thread, "confirm": nonce });
        let (st, _, body) = post_json(&server, &cookie, "/api/repos/main", request).await;
        assert_eq!(std::fs::read(&index).unwrap(), b"\xff", "the index was saved over");
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_eq!(
            git_stdout(&wt_dir, &["symbolic-ref", "--short", "HEAD"]).trim(),
            old_branch,
            "the worktree switched branches although the index could not be saved"
        );
    }

    struct RollbackLockProbe {
        index: PathBuf,
        lock: PathBuf,
        command: &'static str,
        switched: std::sync::atomic::AtomicBool,
    }

    impl HostProbe for RollbackLockProbe {
        fn free_bytes(&self, _path: &Path) -> Result<u64, String> {
            Ok(500 * GB)
        }

        fn swe_night_running(&self) -> bool {
            false
        }

        fn git_timeout(&self, subcommand: &str) -> Duration {
            if subcommand == "checkout" && !self.switched.swap(true, std::sync::atomic::Ordering::SeqCst) {
                std::fs::write(&self.index, b"\xff").unwrap();
            } else if subcommand == self.command && self.switched.load(std::sync::atomic::Ordering::SeqCst) {
                std::fs::write(&self.lock, b"").unwrap();
            }
            Duration::from_secs(60)
        }
    }

    async fn assert_main_reports_rollback_failure(command: &'static str) {
        let s = scratch(&format!("main-rollback-{command}"));
        let (server, cookie, first) = node_with_a_checkout(&s).await;
        std::fs::write(server.config.user_config.as_ref().unwrap(), "[chat_repos]\nallow_main = [\"org/first\"]\n").unwrap();
        let thread = first["thread"].as_str().unwrap();
        let wt = PathBuf::from(first["cwd"].as_str().unwrap());
        // A newly created main must be removed if the save fails and checkout rolls back.
        git_sync(&wt, &["branch", "-D", "main"]);
        let index = index_path(&server.config.codex_home);
        let lock_name = if command == "checkout" { "index.lock" } else { "refs/heads/main.lock" };
        let lock = wt.join(git_stdout(&wt, &["rev-parse", "--git-path", lock_name]).trim());
        let nonce = get_nonce(&server, &cookie, thread, "main").await;
        server.chat_repos.set_probe(Arc::new(RollbackLockProbe {
            index: index.clone(),
            lock: lock.clone(),
            command,
            switched: false.into(),
        }));

        let (status, resp, body) = post_json(
            &server, &cookie, "/api/repos/main", json!({ "thread": thread, "confirm": nonce }),
        ).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert!(lock.exists(), "rollback did not reach git {command}");
        assert_eq!(std::fs::read(index).unwrap(), b"\xff");
        let err = resp["error"].as_str().unwrap();
        assert!(err.contains("chat-repos/index.json cannot be read"), "{err}");
        assert!(err.contains("rollback") && err.contains(command) && err.contains(lock_name), "{err}");
        let expected = if command == "checkout" { "main" } else { first["branch"].as_str().unwrap() };
        assert_eq!(git_stdout(&wt, &["symbolic-ref", "--short", "HEAD"]).trim(), expected);
        // Even when checkout back failed, HEAD must still resolve to the checked-out main commit.
        assert!(!git_stdout(&wt, &["rev-parse", "--verify", "HEAD"]).trim().is_empty());
    }

    #[tokio::test]
    async fn main_reports_save_and_rollback_checkout_errors() {
        assert_main_reports_rollback_failure("checkout").await;
    }

    #[tokio::test]
    async fn main_reports_save_and_rollback_update_ref_errors() {
        assert_main_reports_rollback_failure("update-ref").await;
    }

    /// Commits on main in `wt`, presses main, and checks that the commit is still main's tip.
    async fn assert_main_keeps_a_commit_made_on_main(server: &Arc<Server>, cookie: &str, first: &Value) {
        let thread = first["thread"].as_str().unwrap();
        let wt = PathBuf::from(first["cwd"].as_str().unwrap());
        assert_eq!(git_stdout(&wt, &["symbolic-ref", "--short", "HEAD"]).trim(), "main");
        let records = load_index(&server.config.codex_home);
        assert_eq!(records[0].branch.as_deref(), first["branch"].as_str(), "the record must still name the old branch");
        std::fs::write(wt.join("unpushed.txt"), "not on the forge yet\n").unwrap();
        git_sync(&wt, &["add", "unpushed.txt"]);
        git_sync(&wt, &["-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid", "commit", "-m", "Unpushed work"]);
        let committed = git_stdout(&wt, &["rev-parse", "HEAD"]);

        let state_uri = format!("/api/repos/state?thread={thread}");
        let (status, state, _) = get_json(server, cookie, &state_uri).await;
        assert_eq!(status, StatusCode::OK, "{state}");
        assert!(state["branch_mismatch"].is_string(), "the old record must show a mismatch: {state}");

        let nonce = get_nonce(server, cookie, thread, "main").await;
        let (status, _, body) =
            post_json(server, cookie, "/api/repos/main", json!({ "thread": thread, "confirm": nonce })).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(git_stdout(&wt, &["rev-parse", "refs/heads/main"]), committed, "pressing main dropped the commit made on main");
        assert!(wt.join("unpushed.txt").exists(), "the committed file is gone from the worktree");
        let (status, state, _) = get_json(server, cookie, &state_uri).await;
        assert_eq!(status, StatusCode::OK, "{state}");
        assert!(state["branch_mismatch"].is_null(), "the mismatch notice stayed after pressing main: {state}");
        assert_eq!(load_index(&server.config.codex_home)[0].branch.as_deref(), Some("main"));

        let (status, resp, body) =
            post_json(server, cookie, "/api/repos/main", json!({ "thread": thread, "confirm": nonce })).await;
        assert_eq!(status, StatusCode::CONFLICT, "the confirmation was still usable after pressing main: {body}");
        assert_eq!(resp["code"], "expired", "{body}");
    }

    #[tokio::test]
    async fn main_after_a_failed_save_and_rollback_keeps_a_commit_made_on_main() {
        let s = scratch("main-after-failed-save");
        let (server, cookie, first) = node_with_a_checkout(&s).await;
        std::fs::write(server.config.user_config.as_ref().unwrap(), "[chat_repos]\nallow_main = [\"org/first\"]\n").unwrap();
        let thread = first["thread"].as_str().unwrap();
        let wt = PathBuf::from(first["cwd"].as_str().unwrap());
        let index = index_path(&server.config.codex_home);
        let good = std::fs::read(&index).unwrap();
        let lock = wt.join(git_stdout(&wt, &["rev-parse", "--git-path", "index.lock"]).trim());
        let nonce = get_nonce(&server, &cookie, thread, "main").await;
        server.chat_repos.set_probe(Arc::new(RollbackLockProbe {
            index: index.clone(),
            lock: lock.clone(),
            command: "checkout",
            switched: false.into(),
        }));
        let (status, _, body) =
            post_json(&server, &cookie, "/api/repos/main", json!({ "thread": thread, "confirm": nonce })).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert!(lock.exists(), "the switch back was not tried");

        // Repair both, and stop the probe from putting the lock back at the next checkout.
        server.chat_repos.set_probe(Arc::new(DamagingProbe(index.clone(), "no such command")));
        std::fs::remove_file(&lock).unwrap();
        std::fs::write(&index, &good).unwrap();
        assert_main_keeps_a_commit_made_on_main(&server, &cookie, &first).await;
    }

    #[tokio::test]
    async fn main_from_the_phone_branch_accepts_equal_and_behind_local_main() {
        let s = scratch("main-equal-and-behind");
        let (server, cookie, first) = node_with_a_checkout(&s).await;
        std::fs::write(server.config.user_config.as_ref().unwrap(), "[chat_repos]\nallow_main = [\"org/first\"]\n").unwrap();
        let wt = PathBuf::from(first["cwd"].as_str().unwrap());
        let thread = first["thread"].as_str().unwrap();
        let first_tip = git_stdout(&wt, &["rev-parse", "refs/heads/main"]);
        assert_eq!(git_stdout(&wt, &["rev-parse", "refs/remotes/origin/main"]), first_tip);
        let nonce = get_nonce(&server, &cookie, thread, "main").await;
        let (status, _, body) =
            post_json(&server, &cookie, "/api/repos/main", json!({ "thread": thread, "confirm": nonce })).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(git_stdout(&wt, &["rev-parse", "HEAD"]), first_tip);

        git_sync(&wt, &["checkout", first["branch"].as_str().unwrap()]);
        let seed = s.dir.join("seed-work/org_first");
        git_sync(&seed, &["commit", "--allow-empty", "-m", "Advance main"]);
        git_sync(&seed, &["push", "origin", "main"]);
        let upstream_tip = git_stdout(&seed, &["rev-parse", "HEAD"]);
        assert_ne!(upstream_tip, first_tip);

        let nonce = get_nonce(&server, &cookie, thread, "main").await;
        let (status, _, body) =
            post_json(&server, &cookie, "/api/repos/main", json!({ "thread": thread, "confirm": nonce })).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(git_stdout(&wt, &["symbolic-ref", "--short", "HEAD"]).trim(), "main");
        assert_eq!(git_stdout(&wt, &["rev-parse", "HEAD"]), upstream_tip);
        assert_eq!(load_index(&server.config.codex_home)[0].branch.as_deref(), Some("main"));
    }

    #[tokio::test]
    async fn main_from_the_phone_branch_refuses_to_drop_unpushed_commits() {
        let s = scratch("main-back-on-phone");
        let (server, cookie, first) = node_with_a_checkout(&s).await;
        std::fs::write(server.config.user_config.as_ref().unwrap(), "[chat_repos]\nallow_main = [\"org/first\"]\n").unwrap();
        let wt = PathBuf::from(first["cwd"].as_str().unwrap());
        git_sync(&wt, &["checkout", "main"]);
        std::fs::write(wt.join("unpushed.txt"), "not on the forge yet\n").unwrap();
        git_sync(&wt, &["add", "unpushed.txt"]);
        git_sync(&wt, &["-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid", "commit", "-m", "Unpushed work"]);
        let committed = git_stdout(&wt, &["rev-parse", "HEAD"]);
        let phone = first["branch"].as_str().unwrap();
        git_sync(&wt, &["checkout", phone]);
        let thread = first["thread"].as_str().unwrap();
        let nonce = get_nonce(&server, &cookie, thread, "main").await;
        let (status, resp, body) =
            post_json(&server, &cookie, "/api/repos/main", json!({ "thread": thread, "confirm": nonce })).await;
        assert_eq!(
            git_stdout(&wt, &["rev-parse", "refs/heads/main"]),
            committed,
            "pressing main dropped its local commit (HTTP {status}: {body})"
        );
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(resp["code"], "main_has_unpushed_commits", "{body}");
        assert!(body.contains("Push main") && body.contains("computer"), "{body}");
        assert_eq!(git_stdout(&wt, &["symbolic-ref", "--short", "HEAD"]).trim(), phone);
        assert_eq!(load_index(&server.config.codex_home)[0].branch.as_deref(), Some(phone));

        // A new tip on the forge makes the histories diverge. The refusal still
        // preserves local main and uses the language selected on the phone.
        let seed = s.dir.join("seed-work/org_first");
        git_sync(&seed, &["commit", "--allow-empty", "-m", "Advance main"]);
        git_sync(&seed, &["push", "origin", "main"]);
        let french_cookie = format!("{cookie}; {}=fr", crate::access_i18n::COOKIE);
        let nonce = get_nonce(&server, &french_cookie, thread, "main").await;
        let (status, resp, body) =
            post_json(&server, &french_cookie, "/api/repos/main", json!({ "thread": thread, "confirm": nonce })).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(resp["code"], "main_has_unpushed_commits", "{body}");
        assert!(body.contains("Envoyez main") && body.contains("ordinateur"), "{body}");
        assert_eq!(git_stdout(&wt, &["rev-parse", "refs/heads/main"]), committed);
        assert_eq!(git_stdout(&wt, &["symbolic-ref", "--short", "HEAD"]).trim(), phone);
    }

    #[tokio::test]
    async fn main_after_a_checkout_of_main_by_hand_keeps_a_commit_made_on_main() {
        let s = scratch("main-after-hand-checkout");
        let (server, cookie, first) = node_with_a_checkout(&s).await;
        std::fs::write(server.config.user_config.as_ref().unwrap(), "[chat_repos]\nallow_main = [\"org/first\"]\n").unwrap();
        git_sync(Path::new(first["cwd"].as_str().unwrap()), &["checkout", "main"]);
        assert_main_keeps_a_commit_made_on_main(&server, &cookie, &first).await;
    }

    #[tokio::test]
    async fn a_switch_to_main_with_a_damaged_sibling_record_keeps_branch_index_and_nonce() {
        let s = scratch("index-sibling-damaged-main");
        let (server, cookie, first) = node_with_a_checkout(&s).await;
        std::fs::write(
            server.config.user_config.as_ref().unwrap(),
            "[chat_repos]\nallow_main = [\"org/first\"]\n",
        )
        .unwrap();
        let index = index_path(&server.config.codex_home);
        let good = std::fs::read(&index).unwrap();
        let thread = first["thread"].as_str().unwrap();
        let old_branch = first["branch"].as_str().unwrap();
        let wt_dir = PathBuf::from(first["cwd"].as_str().unwrap());
        let base_git = root_dir(&server.config.codex_home).join("org/first/base.git");
        let main_before = git_stdout(&base_git, &["for-each-ref", "refs/heads/main"]);
        let nonce = get_nonce(&server, &cookie, thread, "main").await;

        let mut with_bad_sibling: Value = serde_json::from_slice(&good).unwrap();
        let mut bad = with_bad_sibling[0].clone();
        bad["thread"] = json!(if thread == "deadbeef" { "feedface" } else { "deadbeef" });
        bad.as_object_mut().unwrap().remove("base");
        with_bad_sibling.as_array_mut().unwrap().push(bad);
        let damaged = serde_json::to_vec(&with_bad_sibling).unwrap();
        std::fs::write(&index, &damaged).unwrap();

        let (st, resp, body) = post_json(
            &server,
            &cookie,
            "/api/repos/main",
            json!({ "thread": thread, "confirm": nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert!(resp.get("error").and_then(Value::as_str).is_some(), "{body}");
        assert_eq!(std::fs::read(&index).unwrap(), damaged, "the index bytes changed");
        assert_eq!(
            git_stdout(&wt_dir, &["symbolic-ref", "--short", "HEAD"]).trim(),
            old_branch,
            "the worktree switched branches despite a damaged sibling record"
        );
        assert_eq!(git_stdout(&base_git, &["for-each-ref", "refs/heads/main"]), main_before, "the base's main moved");

        // Repairing the index allows retrying with the same confirmation nonce.
        std::fs::write(&index, &good).unwrap();
        let (st_ok, switched, body_ok) = post_json(
            &server,
            &cookie,
            "/api/repos/main",
            json!({ "thread": thread, "confirm": nonce }),
        )
        .await;
        assert_eq!(st_ok, StatusCode::OK, "refusal must not spend the mutation nonce: {body_ok}");
        assert_eq!(switched["branch"], "main");
        assert_eq!(git_stdout(&wt_dir, &["symbolic-ref", "--short", "HEAD"]).trim(), "main");
    }

    struct UnreadableOnceProbe {
        path: PathBuf,
        subcommand: &'static str,
        fired: std::sync::atomic::AtomicBool,
    }

    impl HostProbe for UnreadableOnceProbe {
        fn free_bytes(&self, _path: &Path) -> Result<u64, String> {
            Ok(500 * GB)
        }

        fn swe_night_running(&self) -> bool {
            false
        }

        fn git_timeout(&self, subcommand: &str) -> Duration {
            if subcommand == self.subcommand
                && !self.fired.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o000)).unwrap();
                    if std::fs::read(&self.path).is_ok() {
                        let saved = std::fs::read(&self.path).unwrap();
                        std::fs::write(self.path.with_extension("bak"), saved).unwrap();
                        std::fs::remove_file(&self.path).unwrap();
                        std::fs::create_dir(&self.path).unwrap();
                    }
                }
                #[cfg(not(unix))]
                {
                    let saved = std::fs::read(&self.path).unwrap();
                    std::fs::write(self.path.with_extension("bak"), saved).unwrap();
                    std::fs::remove_file(&self.path).unwrap();
                    std::fs::create_dir(&self.path).unwrap();
                }
            }
            Duration::from_secs(60)
        }
    }

    #[tokio::test]
    async fn an_index_unreadable_between_check_and_save_in_main_keeps_git_and_index_in_sync() {
        let s = scratch("index-unreadable-late-main");
        let (server, cookie, first) = node_with_a_checkout(&s).await;
        std::fs::write(
            server.config.user_config.as_ref().unwrap(),
            "[chat_repos]\nallow_main = [\"org/first\"]\n",
        )
        .unwrap();
        let index = index_path(&server.config.codex_home);
        let good = std::fs::read(&index).unwrap();
        let thread = first["thread"].as_str().unwrap();
        let old_branch = first["branch"].as_str().unwrap();
        let wt_dir = PathBuf::from(first["cwd"].as_str().unwrap());

        std::fs::write(wt_dir.join("branch-only.txt"), "ahead\n").unwrap();
        git_sync(
            &wt_dir,
            &["-c", "user.name=owner", "-c", "user.email=owner@127.0.0.1", "add", "branch-only.txt"],
        );
        git_sync(
            &wt_dir,
            &["-c", "user.name=owner", "-c", "user.email=owner@127.0.0.1", "commit", "-m", "branch work"],
        );
        let branch_head = git_stdout(&wt_dir, &["rev-parse", "HEAD"]).trim().to_string();

        let base_git = root_dir(&server.config.codex_home).join("org/first/base.git");
        let main_before = git_stdout(&base_git, &["for-each-ref", "refs/heads/main"]);
        let nonce = get_nonce(&server, &cookie, thread, "main").await;
        server.chat_repos.set_probe(Arc::new(UnreadableOnceProbe {
            path: index.clone(),
            subcommand: "checkout",
            fired: std::sync::atomic::AtomicBool::new(false),
        }));

        let (st, _, body) = post_json(
            &server,
            &cookie,
            "/api/repos/main",
            json!({ "thread": thread, "confirm": nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "{body}");

        if index.is_dir() {
            std::fs::remove_dir(&index).unwrap();
            std::fs::rename(index.with_extension("bak"), &index).unwrap();
        } else {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&index, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
        }
        assert_eq!(std::fs::read(&index).unwrap(), good, "the index was saved over");

        let records = load_index(&server.config.codex_home);
        let rec = records.iter().find(|r| r.thread == thread).unwrap();
        let actual_branch = git_stdout(&wt_dir, &["symbolic-ref", "--short", "HEAD"]).trim().to_string();
        assert_eq!(actual_branch, old_branch, "Git stayed on main after the index read failed");
        assert_eq!(rec.branch.as_deref(), Some(actual_branch.as_str()));
        assert_eq!(git_stdout(&wt_dir, &["rev-parse", "HEAD"]).trim(), branch_head);
        assert!(wt_dir.join("branch-only.txt").exists());
        assert_eq!(git_stdout(&base_git, &["for-each-ref", "refs/heads/main"]), main_before, "the base's main moved");
    }

    #[test]
    fn a_thread_is_not_recorded_over_an_index_with_a_record_that_cannot_be_read() {
        let s = scratch("index-record-thread");
        let home = s.dir.join("home");
        let checkout = root_dir(&home).join("org/first/signal-deadbeef");
        std::fs::create_dir_all(&checkout).unwrap();
        let good = json!({
            "thread": "deadbeef", "repo": "org/first", "bridge": "signal", "chat": "c1", "device": "owner",
            "dir": checkout.to_string_lossy(), "branch": "phone/deadbeef", "base": "main", "app_threads": [],
            "read_only": false, "created": 1, "last_used": 1,
        });
        let good = serde_json::to_vec(&json!([good])).unwrap();
        for (what, bytes) in damaged_indexes(&good) {
            std::fs::write(index_path(&home), &bytes).unwrap();
            assert!(record_app_thread(&home, &checkout, "thr-1").is_err(), "{what}");
            assert_eq!(std::fs::read(index_path(&home)).unwrap(), bytes, "{what}");
        }
        std::fs::remove_file(index_path(&home)).unwrap();
        assert!(!record_app_thread(&home, &checkout, "thr-1").unwrap(), "no index yet");
    }

    /// The chats' current repositories are saved whole by the same open.
    #[tokio::test]
    async fn current_repositories_that_cannot_be_read_are_never_saved_over() {
        let s = scratch("current-damaged");
        let (server, cookie, _) = node_with_a_checkout(&s).await;
        let home = &server.config.codex_home;
        let current = current_repos_path(home);
        let good = std::fs::read(&current).unwrap();
        for bytes in [[&good[..], b"\xff"].concat(), b"[]".to_vec(), br#"{"signal:c1":1}"#.to_vec()] {
            std::fs::write(&current, &bytes).unwrap();
            let second = json!({ "repo": "org/second", "bridge": "signal", "chat": "c2" });
            let (st, _, body) = post_json(&server, &cookie, "/api/repos/open", second).await;
            assert_eq!(std::fs::read(&current).unwrap(), bytes, "an open saved over it");
            assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
            assert!(server.chat_repos.clear_current_repo(home, "signal:c2").is_err());
            assert_eq!(std::fs::read(&current).unwrap(), bytes, "an /off saved over it");
        }
        std::fs::write(&current, &good).unwrap();
        assert_eq!(server.chat_repos.current_repo(home, "signal:c1").as_deref(), Some("org/first"));
    }

    #[tokio::test]
    async fn repo_off_with_a_damaged_entry_for_another_chat_returns_an_error_and_keeps_current_json() {
        let s = scratch("off-current-sibling-damaged");
        let (server, cookie, _) = node_with_a_checkout(&s).await;
        let current = current_repos_path(&server.config.codex_home);
        let damaged = br#"{"signal:c1":"org/first","signal:c2":1}"#.to_vec();
        std::fs::write(&current, &damaged).unwrap();

        let (st, resp, body) = post_json(
            &server,
            &cookie,
            "/api/repos/off",
            json!({ "bridge": "signal", "chat": "c1" }),
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "/off must answer an error: {body}");
        assert_ne!(resp.get("ok"), Some(&json!(true)), "/off must never answer ok:true on error: {body}");
        assert!(
            resp.get("error")
                .and_then(Value::as_str)
                .is_some_and(|e| e.contains("chat-repos/current.json")),
            "{body}"
        );
        assert_eq!(std::fs::read(&current).unwrap(), damaged, "current.json bytes were changed");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let chat_repos_dir = root_dir(&server.config.codex_home);
            std::fs::remove_dir_all(&chat_repos_dir).unwrap();
            std::fs::set_permissions(&server.config.codex_home, std::fs::Permissions::from_mode(0o500)).unwrap();
            let unwritable = std::fs::create_dir(&chat_repos_dir).is_err();
            if unwritable {
                let (st_w, resp_w, body_w) = post_json(
                    &server,
                    &cookie,
                    "/api/repos/off",
                    json!({ "bridge": "signal", "chat": "c1" }),
                )
                .await;
                assert_eq!(st_w, StatusCode::INTERNAL_SERVER_ERROR, "/off must propagate write error: {body_w}");
                assert_ne!(resp_w.get("ok"), Some(&json!(true)), "{body_w}");
            }
            std::fs::set_permissions(&server.config.codex_home, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
    }

    #[tokio::test]
    async fn repo_main_uses_default_branch_refuses_other_worktree_and_push_rechecks_allow_main() {
        let s = scratch("main-default-branch");
        let bare = make_bare_repo(&s.dir, "org/trunkrepo");
        // Rename the bare repo's default branch from `main` to `trunk`.
        let seed_work = s.dir.join("seed-work").join("org_trunkrepo");
        git_sync(&seed_work, &["branch", "-M", "trunk"]);
        git_sync(&seed_work, &["push", "origin", "trunk"]);
        git_sync(&bare, &["symbolic-ref", "HEAD", "refs/heads/trunk"]);

        let (forge_url, _forge_handle) = start_fake_forge(json!([
            {
                "full_name": "org/trunkrepo",
                "default_branch": "trunk",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": true,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]))
        .await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            s.dir.join("user/.gitconfig"),
            "[user]\n\tname = owner\n\temail = owner@127.0.0.1\n",
        )
        .unwrap();
        std::fs::write(
            server.config.user_config.as_ref().unwrap(),
            "[chat_repos]\nallow_main = [\"org/trunkrepo\"]\n",
        )
        .unwrap();
        let cookie = owner_cookie(&server).await;

        let (_, open1, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/trunkrepo", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let thread1 = open1["thread"].as_str().unwrap().to_string();
        let wt1 = PathBuf::from(open1["cwd"].as_str().unwrap());

        let (_, open2, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/trunkrepo", "bridge": "signal", "chat": "c2" }),
        )
        .await;
        let thread2 = open2["thread"].as_str().unwrap().to_string();
        let (_, allowed_state, _) = get_json(&server, &cookie, &format!("/api/repos/state?thread={thread1}")).await;
        assert_eq!(allowed_state["allow_main"], json!(true), "{allowed_state}");
        assert_eq!(allowed_state["merge_in_progress"], json!(false), "{allowed_state}");

        // 1. Switching thread1 with `/api/repos/main` switches to `trunk` (record.base), not `main`.
        let m_nonce1 = get_nonce(&server, &cookie, &thread1, "main").await;
        let (st, m_res1, body1) = post_json(
            &server,
            &cookie,
            "/api/repos/main",
            json!({ "thread": thread1, "confirm": m_nonce1 }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body1}");
        assert_eq!(m_res1["branch"], "trunk");

        // 2. Switching thread2 to `trunk` while thread1 already has `trunk` checked out is refused with 409.
        let m_nonce2 = get_nonce(&server, &cookie, &thread2, "main").await;
        let (st, _, body2) = post_json(
            &server,
            &cookie,
            "/api/repos/main",
            json!({ "thread": thread2, "confirm": m_nonce2 }),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT, "{body2}");
        assert!(body2.contains("already checked out in another worktree"), "{body2}");

        // 3. Commit on `trunk` in thread1, then remove `org/trunkrepo` from `allow_main` and verify
        // `/api/repos/push` re-checks `allow_main` and refuses with 403.
        std::fs::write(wt1.join("trunk.txt"), "on trunk\n").unwrap();
        let c_nonce = get_nonce(&server, &cookie, &thread1, "commit").await;
        let (st, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread1, "message": "commit on trunk", "confirm": c_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        std::fs::write(server.config.user_config.as_ref().unwrap(), "[chat_repos]\nallow_main = []\n").unwrap();
        let p_nonce = get_nonce(&server, &cookie, &thread1, "push").await;
        let (st, _, p_body) = post_json(
            &server,
            &cookie,
            "/api/repos/push",
            json!({ "thread": thread1, "confirm": p_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{p_body}");
        assert!(p_body.contains("ragon chat repos allow-main org/trunkrepo"), "{p_body}");
    }

    #[tokio::test]
    async fn a_cut_diff_keeps_everything_before_the_cut_even_after_a_byte_that_is_not_utf8() {
        let s = scratch("diff-latin1");
        let (server, _probe) = test_server(&s.dir, None, false);
        let mut text = "Caf".as_bytes().to_vec();
        text.push(0xE9); // Latin-1, not UTF-8
        text.extend_from_slice(b"\n");
        text.extend_from_slice("€ abcdefghijklmnopqrstuvwxyz\n".repeat(MAX_DIFF_OUTPUT_BYTES / 30 + 500).as_bytes());
        std::fs::write(s.dir.join("big.txt"), text).unwrap();
        let diff = run_git_diff_capped(&server, &s.dir, &["diff", "--no-index", "--", "/dev/null", "big.txt"], false).await.unwrap();
        assert!(diff.ends_with(DIFF_CUT_SUFFIX), "the diff was cut");
        assert!(diff.len() > MAX_DIFF_OUTPUT_BYTES - 8, "only the split character is dropped: {} bytes", diff.len());
    }

    /// Bug #6235: at the limit the chat diff ends what Git started too.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_timed_out_diff_ends_the_program_git_started() {
        let s = scratch("diff-tree");
        let (server, probe) = test_server(&s.dir, None, false);
        let repo = s.dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git_sync(&repo, &["init", "-q"]);
        let marker = s.dir.join("pid");
        // Git's own shell writes the Windows number of the program it leaves running.
        let slow = format!(
            "!sleep 600 & cat /proc/$!/winpid > '{}'; wait",
            marker.display().to_string().replace('\\', "/")
        );
        git_sync(&repo, &["config", "alias.slow", &slow]);
        probe.set_git_timeout_ms(20_000);
        let error = run_git_diff_capped(&server, &repo, &["slow"], false)
            .await
            .unwrap_err();
        assert!(error.contains("timed out"), "{error}");
        let pid = std::fs::read_to_string(&marker).unwrap().trim().to_string();
        let filter = format!("PID eq {pid}");
        let listed = || {
            let output = std::process::Command::new("tasklist")
                .args(["/nh", "/fo", "csv", "/fi", &filter])
                .output()
                .unwrap();
            assert!(output.status.success());
            String::from_utf8_lossy(&output.stdout).contains(&format!("\"{pid}\""))
        };
        for _ in 0..100 {
            if !listed() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the program that Git started still runs: {pid}");
    }

    #[tokio::test]
    async fn a_diff_that_warns_more_than_a_pipe_holds_still_finishes() {
        let s = scratch("diff-stderr-flood");
        let (server, _probe) = test_server(&s.dir, None, false);
        let repo = s.dir.join("crlf");
        std::fs::create_dir_all(&repo).unwrap();
        git_sync(&repo, &["init", "-q"]);
        // Each changed file with LF endings under core.autocrlf costs a warning line on stderr:
        // 400 long names make about 100 KiB, more than a pipe holds.
        for i in 0..400 {
            std::fs::write(repo.join(format!("f{i:0150}.txt")), "a\n").unwrap();
        }
        git_sync(&repo, &["add", "."]);
        git_sync(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                "seed",
            ],
        );
        git_sync(&repo, &["config", "core.autocrlf", "true"]);
        for i in 0..400 {
            std::fs::write(repo.join(format!("f{i:0150}.txt")), "a\nb\n").unwrap();
        }
        let diff = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            run_git_diff_capped(&server, &repo, &["diff", "HEAD"], true),
        )
        .await
        .expect("the diff finished instead of waiting on a full stderr pipe")
        .unwrap();
        assert_eq!(
            diff.matches("+b").count(),
            400,
            "every file's change is in the diff"
        );
    }

    #[tokio::test]
    async fn off_and_current_find_the_repo_open_set_for_a_chat_id_that_names_its_bridge() {
        let s = scratch("chat-key");
        let bare = make_bare_repo(&s.dir, "org/keyrepo");
        let (forge_url, _forge_handle) = start_fake_forge(json!([
            {
                "full_name": "org/keyrepo",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": true,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]))
        .await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        let cookie = owner_cookie(&server).await;
        let (st, opened, body) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/keyrepo", "bridge": "signal", "chat": "signal:+1555" }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        std::fs::write(
            PathBuf::from(opened["cwd"].as_str().unwrap()).join("left.txt"),
            "not committed\n",
        )
        .unwrap();
        let bridge = bridge_session_cookie(&server).await;
        let (_, current, body) = get_json(&server, &bridge, "/api/repos/current?bridge=signal&chat=signal:%2B1555").await;
        assert_eq!(current["repo"], "org/keyrepo", "{body}");
        let (st, off, body) = post_json(
            &server,
            &cookie,
            "/api/repos/off",
            json!({ "bridge": "signal", "chat": "signal:+1555" }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(
            off["uncommitted"], 1,
            "the file left behind is counted: {body}"
        );
        assert_eq!(
            server
                .chat_repos
                .current_repo(&server.config.codex_home, "signal:+1555"),
            None,
            "/off cleared what /open set"
        );
        // A second /off has no repository to turn off: it names none.
        let (st, again, body) = post_json(
            &server,
            &cookie,
            "/api/repos/off",
            json!({ "bridge": "signal", "chat": "signal:+1555" }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(again["repo"], Value::Null, "{body}");
    }

    // `a*` is not a file name Windows allows.
    #[cfg(unix)]
    #[tokio::test]
    async fn diff_lists_name_files_as_they_are_and_a_file_s_diff_is_that_file_only() {
        let s = scratch("diff-names");
        let bare = make_bare_repo(&s.dir, "org/names");
        let (forge_url, _forge_handle) = start_fake_forge(json!([
            {
                "full_name": "org/names",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": true,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]))
        .await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        let cookie = owner_cookie(&server).await;
        let (st, opened, body) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/names", "bridge": "web", "chat": "web:names" }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let thread = opened["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(opened["cwd"].as_str().unwrap());
        git_sync(&wt, &["config", "user.email", "dev@127.0.0.1"]);
        git_sync(&wt, &["config", "user.name", "dev"]);
        // A rename, a name git would quote, and a name that is also a glob for another file.
        git_sync(&wt, &["mv", "README.md", "notes.md"]);
        std::fs::write(wt.join("caf\u{e9}.txt"), "one\n").unwrap();
        std::fs::write(wt.join("a*"), "star\n").unwrap();
        std::fs::write(wt.join("ab"), "plain\n").unwrap();
        git_sync(&wt, &["add", "-A"]);
        git_sync(&wt, &["commit", "-m", "names"]);

        let (st, listed, body) = get_json(
            &server,
            &cookie,
            &format!("/api/repos/diff?thread={thread}&scope=branch"),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let mut paths: Vec<&str> = listed
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["path"].as_str().unwrap())
            .collect();
        paths.sort();
        assert_eq!(
            paths,
            ["README.md", "a*", "ab", "caf\u{e9}.txt", "notes.md"],
            "{body}"
        );

        let (st, one, body) = get_json(
            &server,
            &cookie,
            &format!("/api/repos/diff?thread={thread}&scope=branch&path=a%2A"),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let text = one["diff"].as_str().unwrap();
        assert!(text.contains("+star") && !text.contains("+plain"), "{text}");

        std::fs::write(wt.join("a*"), "star\nmore\n").unwrap();
        std::fs::write(wt.join("ab"), "plain\nmore\n").unwrap();
        let (st, one, body) = get_json(
            &server,
            &cookie,
            &format!("/api/repos/diff?thread={thread}&scope=uncommitted&path=a%2A"),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let text = one["diff"].as_str().unwrap();
        assert!(text.contains("a/a*") && !text.contains("a/ab"), "{text}");
    }

    #[tokio::test]
    async fn forge_reply_read_stops_at_the_wire_limit() {
        let header = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n";
        let mut reply = header.to_vec();
        reply.resize(MAX_FORGE_RESPONSE_BYTES, b'x');
        let mut at_limit = std::io::Cursor::new(reply.as_slice());
        let (status, body) = read_forge_response(&mut at_limit).await.unwrap();
        assert_eq!(status, 200);
        assert_eq!(body.as_slice(), &reply[header.len()..]);

        reply.extend_from_slice(b"xx");
        let mut over_limit = std::io::Cursor::new(reply.as_slice());
        let result = read_forge_response(&mut over_limit).await;
        assert_eq!(over_limit.position(), MAX_FORGE_RESPONSE_BYTES as u64 + 1);
        assert_eq!(result, Err("response from forge is too large".to_string()));
    }

    #[test]
    fn a_chunked_forge_reply_cut_short_is_an_error() {
        assert_eq!(
            decode_chunked(b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"),
            Ok(b"hello world".to_vec())
        );
        for cut in [
            &b"5\r\nhello\r\n"[..],
            b"5\r\nhel",
            b"5\r\nhello\r\n6\r\n wo",
            b"zz\r\nhello\r\n0\r\n\r\n",
        ] {
            assert!(
                decode_chunked(cut).is_err(),
                "{}",
                String::from_utf8_lossy(cut)
            );
        }
    }

    #[tokio::test]
    async fn the_owner_identity_is_read_through_an_included_git_config() {
        let s = scratch("identity-include");
        let (server, _probe) = test_server(&s.dir, None, true);
        std::fs::write(
            s.dir.join("user/identity.inc"),
            "[user]\n\tname = owner\n\temail = owner@127.0.0.1\n",
        )
        .unwrap();
        std::fs::write(
            s.dir.join("user/.gitconfig"),
            "[include]\n\tpath = identity.inc\n",
        )
        .unwrap();
        assert_eq!(
            read_owner_git_identity(&server).await,
            Ok(("owner".to_string(), "owner@127.0.0.1".to_string())),
            "git itself reads the included file, so the commit identity must too"
        );
    }

    #[test]
    fn a_repository_name_may_hold_two_dots_but_not_a_dot_dot_segment() {
        // Forgejo allows `a..b`; only a whole `..` segment would leave the folder.
        assert!(valid_repo_name("org/a..b"));
        assert!(valid_repo_name("org..x/repo"));
        for bad in [
            "org/..",
            "../repo",
            "org/.",
            "org/a/b",
            "org/a\\b",
            "/org/repo",
            "https://h/o/r",
            "org/a b",
        ] {
            assert!(!valid_repo_name(bad), "{bad}");
        }
    }

    #[tokio::test]
    async fn open_fails_when_the_chat_s_current_repository_cannot_be_saved() {
        let s = scratch("current-unsaved");
        let bare = make_bare_repo(&s.dir, "org/unsaved");
        let (forge_url, _forge_handle) = start_fake_forge(json!([
            {
                "full_name": "org/unsaved",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": true,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]))
        .await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        let cookie = owner_cookie(&server).await;
        // A directory where current.json belongs: the write cannot land.
        std::fs::create_dir_all(current_repos_path(&server.config.codex_home)).unwrap();
        let (st, _, body) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/unsaved", "bridge": "signal", "chat": "signal:+1555" }),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::INTERNAL_SERVER_ERROR,
            "an /open the chat will not remember must not report success: {body}"
        );
    }

    #[tokio::test]
    async fn empty_forge_repository_requires_an_initial_commit() {
        let s = scratch("unborn");
        let bare = s.dir.join("empty.git");
        std::fs::create_dir(&bare).unwrap();
        git_sync(&bare, &["init", "--bare", "--initial-branch=main"]);
        let listing = json!([{
            "full_name": "org/empty",
            "default_branch": "main",
            "private": true,
            "permissions": { "pull": true, "push": true },
            "clone_url": format!("file://{}", bare.display()),
        }]);
        let (forge_url, _forge, _forge_task) = start_fake_forge_with_state(listing).await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        let cookie = owner_cookie(&server).await;
        let open = json!({ "repo": "org/empty", "bridge": "signal", "chat": "c1" });
        let (status, _, body) = post_json(&server, &cookie, "/api/repos/open", open).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.contains("initial commit"), "{body}");
    }

    #[tokio::test]
    async fn a_read_only_checkout_gets_its_phone_branch_once_the_repo_is_writable() {
        let s = scratch("ro-to-rw");
        let bare = make_bare_repo(&s.dir, "org/rorepo");
        let listing = |push: bool| {
            json!([{
                "full_name": "org/rorepo",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": true,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": push, "admin": false },
                "clone_url": format!("file://{}", bare.display()),
            }])
        };
        let (forge_url, forge, _forge_task) = start_fake_forge_with_state(listing(false)).await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        let cookie = owner_cookie(&server).await;
        let open = json!({ "repo": "org/rorepo", "bridge": "signal", "chat": "c1" });
        let (st, opened, body) = post_json(&server, &cookie, "/api/repos/open", open.clone()).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(opened["read_only"], true);
        assert!(opened["branch"].is_null());
        let thread = opened["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(opened["cwd"].as_str().unwrap());

        *forge.repos.lock().unwrap() = listing(true);
        server.chat_repos.invalidate_listing_cache().await;
        let (st, again, body) = post_json(&server, &cookie, "/api/repos/open", open).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(again["thread"], json!(thread));
        assert_eq!(again["read_only"], false);
        assert_eq!(again["branch"], json!(format!("phone/{thread}")), "{again}");
        assert_eq!(git_stdout(&wt, &["symbolic-ref", "--short", "HEAD"]).trim(), format!("phone/{thread}"));
    }

    #[tokio::test]

    async fn queued_main_switch_preserves_a_commit_made_on_main() {
        let s = scratch("queued-main");
        let (server, cookie, first) = node_with_a_checkout(&s).await;
        std::fs::write(server.config.user_config.as_ref().unwrap(), "[chat_repos]\nallow_main = [\"org/first\"]\n").unwrap();
        let thread = first["thread"].as_str().unwrap();
        let wt = PathBuf::from(first["cwd"].as_str().unwrap());
        let first_nonce = get_nonce(&server, &cookie, thread, "main").await;
        let second_nonce = get_nonce(&server, &cookie, thread, "main").await;
        let lock = server.chat_repos.repo_mutex("org/first");
        let guard = lock.lock().await;
        let mut first_switch = Box::pin(post_json(
            &server, &cookie, "/api/repos/main", json!({ "thread": thread, "confirm": first_nonce }),
        ));
        let mut second_switch = Box::pin(post_json(
            &server, &cookie, "/api/repos/main", json!({ "thread": thread, "confirm": second_nonce }),
        ));
        let mut between_switches = Box::pin(lock.lock());

        // Each switch clones the repository's Arc immediately before joining the mutex queue.
        // Queue the test's commit between them while both still see the original index record.
        let references = Arc::strong_count(&lock);
        for (request, expected) in [(&mut first_switch, references + 1), (&mut second_switch, references + 2)] {
            tokio::select! {
                result = request => panic!("switch finished before taking the repository lock: {result:?}"),
                result = tokio::time::timeout(Duration::from_secs(10), async {
                    while Arc::strong_count(&lock) < expected {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                }) => result.expect("switch did not join the repository's queue"),
            }
            if expected == references + 1 {
                use std::future::Future as _;
                let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
                assert!(between_switches.as_mut().poll(&mut cx).is_pending());
            }
        }

        drop(guard);
        let (status, _, body) = first_switch.await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let between_switches = between_switches.await;
        assert_eq!(git_stdout(&wt, &["symbolic-ref", "--short", "HEAD"]).trim(), "main");
        std::fs::write(wt.join("unpushed.txt"), "committed between the switches\n").unwrap();
        git_sync(&wt, &["add", "unpushed.txt"]);
        git_sync(&wt, &["-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid", "commit", "-m", "Unpushed work"]);
        let committed = git_stdout(&wt, &["rev-parse", "refs/heads/main"]);
        drop(between_switches);

        let (status, _, body) = second_switch.await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(git_stdout(&wt, &["rev-parse", "refs/heads/main"]), committed, "the second switch dropped the commit made on main");
    }

    #[tokio::test]
    async fn switch_to_main_keeps_an_unpushed_commit_on_main_under_full_access() {
        let s = scratch("full-access-on-main");
        let (server, cookie, opened) = node_with_a_checkout(&s).await;
        std::fs::write(
            server.config.user_config.as_ref().unwrap(),
            "[chat_repos]\nallow_main = [\"org/first\"]\nfull_access = true\n",
        )
        .unwrap();
        let thread = opened["thread"].as_str().unwrap();
        let wt = Path::new(opened["cwd"].as_str().unwrap());
        let nonce = get_nonce(&server, &cookie, thread, "access").await;
        let (status, access, body) = post_json(
            &server,
            &cookie,
            "/api/repos/access",
            json!({ "thread": thread, "level": "full", "typed": "FULL ACCESS org/first", "confirm": nonce }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(access["level"], "full");

        git_sync(wt, &["checkout", "main"]);
        let default_ref = "refs/heads/main";
        assert_eq!(git_stdout(wt, &["symbolic-ref", "HEAD"]).trim(), default_ref);
        std::fs::write(wt.join("unpushed.txt"), "not on the forge yet\n").unwrap();
        git_sync(wt, &["add", "unpushed.txt"]);
        git_sync(
            wt,
            &["-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid", "commit", "-m", "Unpushed work"],
        );
        let committed = git_stdout(wt, &["rev-parse", default_ref]);
        let bare = s.dir.join("forge-bares/org/first.git");
        let forge_tip = git_stdout(&bare, &["rev-parse", default_ref]);
        assert_ne!(committed, forge_tip);
        assert!(git_stdout(wt, &["status", "--porcelain"]).trim().is_empty());

        let (status, state, body) =
            get_json(&server, &cookie, &format!("/api/repos/state?thread={thread}")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(state["full_access"], true);
        assert!(state["branch_mismatch"].is_string(), "{state}");

        let nonce = get_nonce(&server, &cookie, thread, "main").await;
        let (status, switched, body) = post_json(
            &server,
            &cookie,
            "/api/repos/main",
            json!({ "thread": thread, "confirm": nonce }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(switched["branch"], "main");
        assert_eq!(git_stdout(wt, &["rev-parse", default_ref]), committed);
        assert_eq!(git_stdout(wt, &["rev-parse", "HEAD"]), committed);
        assert_eq!(git_stdout(&bare, &["rev-parse", default_ref]), forge_tip);
    }

    #[tokio::test]
    async fn repo_main_again_keeps_the_commits_not_yet_pushed() {
        let s = scratch("main-again");
        let bare = make_bare_repo(&s.dir, "org/mainrepo");
        let (forge_url, _forge_handle) = start_fake_forge(json!([
            {
                "full_name": "org/mainrepo",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": true,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]))
        .await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(s.dir.join("user/.gitconfig"), "[user]\n\tname = owner\n\temail = owner@127.0.0.1\n").unwrap();
        std::fs::write(server.config.user_config.as_ref().unwrap(), "[chat_repos]\nallow_main = [\"org/mainrepo\"]\n").unwrap();
        let cookie = owner_cookie(&server).await;
        let (_, opened, _) =
            post_json(&server, &cookie, "/api/repos/open", json!({ "repo": "org/mainrepo", "bridge": "signal", "chat": "c1" })).await;
        let thread = opened["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(opened["cwd"].as_str().unwrap());

        let nonce = get_nonce(&server, &cookie, &thread, "main").await;
        let (st, _, body) = post_json(&server, &cookie, "/api/repos/main", json!({ "thread": thread, "confirm": nonce })).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        std::fs::write(wt.join("unpushed.txt"), "not on the forge yet\n").unwrap();
        let nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let (st, _, body) =
            post_json(&server, &cookie, "/api/repos/commit", json!({ "thread": thread, "message": "unpushed", "confirm": nonce })).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let head = git_stdout(&wt, &["rev-parse", "HEAD"]);

        // A second /main on a checkout already on main changes nothing.
        let nonce = get_nonce(&server, &cookie, &thread, "main").await;
        let (st, again, body) = post_json(&server, &cookie, "/api/repos/main", json!({ "thread": thread, "confirm": nonce })).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(again["branch"], "main");
        assert_eq!(git_stdout(&wt, &["rev-parse", "HEAD"]), head, "the unpushed commit is still main's tip");
    }

    #[tokio::test]

    async fn phone_repository_picker_includes_repositories_after_page_two_hundred() {
        let repos: Vec<Value> = (1..=401)
            .map(|i| {
                json!({
                    "full_name": format!("org/repo-{i}"),
                    "default_branch": "main",
                    "permissions": { "pull": true },
                    "clone_url": format!("http://127.0.0.1:1/org/repo-{i}.git")
                })
            })
            .collect();
        let (forge_url, forge, _handle) = start_fake_forge_with_state(Value::Array(repos)).await;
        forge.page_cap.store(2, std::sync::atomic::Ordering::SeqCst);
        let s = scratch("large-forge-listing");
        let (server, _) = test_server(&s.dir, Some(forge_url), true);
        let cookie = owner_cookie(&server).await;

        let (status, listed, _) = get_json(&server, &cookie, "/api/repos").await;
        assert_eq!(status, StatusCode::OK);
        let entries = listed.as_array().expect("the picker receives a repository array");
        assert!(
            entries.iter().any(|entry| entry["repo"] == "org/repo-401"),
            "the picker omitted org/repo-401 on page 201 ({} repositories returned)",
            entries.len()
        );
    }

    #[tokio::test]
    async fn forge_lists_are_read_to_the_end_when_the_forge_caps_pages_below_fifty() {
        let repos: Vec<Value> = (0..5)
            .map(|i| json!({ "full_name": format!("org/r{i}"), "default_branch": "main", "permissions": { "pull": true, "push": true }, "clone_url": format!("http://127.0.0.1:1/org/r{i}.git") }))
            .collect();
        let (forge_url, forge, _handle) = start_fake_forge_with_state(Value::Array(repos)).await;
        forge.page_cap.store(2, std::sync::atomic::Ordering::SeqCst);
        let listed = fetch_forge_repos(&forge_url, TEST_TOKEN, true)
            .await
            .unwrap();
        assert_eq!(listed.len(), 5, "every page of repositories is read");

        // The open pull request for this branch sits on page 201.
        {
            let mut pulls = forge.pulls.lock().unwrap();
            for number in 1..=401u64 {
                let head_ref = if number == 401 {
                    "phone/0000abcd".to_string()
                } else {
                    format!("other/{number}")
                };
                pulls.push(FakePull {
                    number,
                    repo: "org/r0".into(),
                    head_ref,
                    base_ref: "main".into(),
                    title: String::new(),
                    mergeable: true,
                    merged: false,
                });
            }
        }
        let number = find_or_create_open_pr(
            &forge_url,
            TEST_TOKEN,
            "org/r0",
            "phone/0000abcd",
            "main",
            "0000abcd",
        )
        .await
        .unwrap();
        assert_eq!(
            number, 401,
            "the existing pull request is found, not a second one opened"
        );
        assert!(
            !forge
                .requests
                .lock()
                .unwrap()
                .iter()
                .any(|(m, _, _)| m == "POST"),
            "no pull request was created"
        );
    }

    #[tokio::test]
    async fn pr_and_merge_on_the_base_branch_are_refused_before_anything_is_pushed() {
        let s = scratch("pr-on-main");
        let bare = make_bare_repo(&s.dir, "org/mainrepo");
        let (forge_url, _forge_handle) = start_fake_forge(json!([
            {
                "full_name": "org/mainrepo",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": true,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]))
        .await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            s.dir.join("user/.gitconfig"),
            "[user]\n\tname = owner\n\temail = owner@127.0.0.1\n",
        )
        .unwrap();
        std::fs::write(
            server.config.user_config.as_ref().unwrap(),
            "[chat_repos]\nallow_main = [\"org/mainrepo\"]\n",
        )
        .unwrap();
        let cookie = owner_cookie(&server).await;
        let (_, opened, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/mainrepo", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let thread = opened["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(opened["cwd"].as_str().unwrap());
        let nonce = get_nonce(&server, &cookie, &thread, "main").await;
        let (st, _, body) = post_json(
            &server,
            &cookie,
            "/api/repos/main",
            json!({ "thread": thread, "confirm": nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        std::fs::write(wt.join("unpushed.txt"), "not on the forge yet\n").unwrap();
        let nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let (st, _, body) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "unpushed", "confirm": nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let forge_main = git_stdout(&bare, &["rev-parse", "main"]);

        // A pull request from main into main cannot exist: /pr and /merge must not push main on the way.
        for action in ["pr", "merge"] {
            let nonce = get_nonce(&server, &cookie, &thread, action).await;
            let (st, _, body) = post_json(
                &server,
                &cookie,
                &format!("/api/repos/{action}"),
                json!({ "thread": thread, "confirm": nonce }),
            )
            .await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "{action}: {body}");
            assert_eq!(
                git_stdout(&bare, &["rev-parse", "main"]),
                forge_main,
                "{action} pushed main"
            );
        }
    }

    #[tokio::test]
    async fn submodule_one_line_off_forge_entry_is_left_empty() {
        let s = scratch("submodule-oneline");
        let bare = make_bare_repo(&s.dir, "org/subtest");
        let seed_work = s.dir.join("seed-work").join("org_subtest");
        // Single-line section header with url (`[submodule "sneaky"] url = ...`) that git accepts.
        std::fs::write(
            seed_work.join(".gitmodules"),
            "[submodule \"sneaky\"] url = https://127.0.0.1:9443/outside/sneaky.git\n\tpath = vendor/sneaky\n",
        )
        .unwrap();
        git_sync(&seed_work, &["add", ".gitmodules"]);
        git_sync(&seed_work, &["commit", "-m", "add one-line submodule"]);
        git_sync(&seed_work, &["push", "origin", "main"]);

        let (forge_url, _forge_handle) = start_fake_forge(json!([
            {
                "full_name": "org/subtest",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": true,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]))
        .await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        let cookie = owner_cookie(&server).await;

        let (st, opened, body) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/subtest", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let notes = opened["notes"].as_array().unwrap();
        assert!(
            notes.iter().any(|n| n.as_str().unwrap().contains("vendor/sneaky")),
            "expected off-forge note for one-line submodule entry: {notes:?}"
        );
        let wt = PathBuf::from(opened["cwd"].as_str().unwrap());
        assert!(!wt.join("vendor/sneaky/.git").exists());
    }

    #[tokio::test]
    async fn a_reopened_checkout_keeps_what_was_put_in_a_submodule_folder() {
        let s = scratch("submodule-reopen");
        let bare = make_bare_repo(&s.dir, "org/subkeep");
        let seed_work = s.dir.join("seed-work").join("org_subkeep");
        std::fs::write(
            seed_work.join(".gitmodules"),
            "[submodule \"ext\"]\n\tpath = vendor/ext\n\turl = https://127.0.0.1:9443/outside/ext.git\n",
        )
        .unwrap();
        let head = git_stdout(&seed_work, &["rev-parse", "HEAD"])
            .trim()
            .to_string();
        git_sync(
            &seed_work,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{head},vendor/ext"),
            ],
        );
        git_sync(&seed_work, &["add", ".gitmodules"]);
        git_sync(&seed_work, &["commit", "-m", "add an off-forge submodule"]);
        git_sync(&seed_work, &["push", "origin", "main"]);

        let (forge_url, _forge_handle) = start_fake_forge(json!([
            {
                "full_name": "org/subkeep",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": true,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]))
        .await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        let cookie = owner_cookie(&server).await;
        let open = json!({ "repo": "org/subkeep", "bridge": "signal", "chat": "c1" });

        let (st, opened, body) = post_json(&server, &cookie, "/api/repos/open", open.clone()).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let wt = PathBuf::from(opened["cwd"].as_str().unwrap());
        // The agent fills the folder left empty (say, with its own copy of the dependency).
        std::fs::create_dir_all(wt.join("vendor/ext")).unwrap();
        std::fs::write(wt.join("vendor/ext/notes.txt"), "the agent's work\n").unwrap();

        let (st, again, body) = post_json(&server, &cookie, "/api/repos/open", open).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(again["cwd"], opened["cwd"]);
        assert_eq!(
            std::fs::read_to_string(wt.join("vendor/ext/notes.txt"))
                .ok()
                .as_deref(),
            Some("the agent's work\n"),
            "re-opening the checkout must not clear a submodule folder"
        );
    }

    /// Bug #6675: with no page left, the turn runs on in the app-server, and its bounds with it.
    #[tokio::test]
    async fn a_turn_keeps_its_bounds_when_the_last_page_following_it_closes() {
        use futures::SinkExt;
        use futures::StreamExt;
        use tokio_tungstenite::tungstenite::Message;

        let s = scratch("watch-orphan");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, _forge_handle) = start_fake_forge(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": false,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]))
        .await;
        let (server, probe) = test_server(&s.dir, Some(forge_url), true);
        probe.set_now_ms(100_000);
        std::fs::write(server.config.user_config.as_ref().unwrap(), "[chat_repos]\nwork_tool_calls = 3\n").unwrap();
        let cookie = owner_cookie(&server).await;
        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());
        server.chat_repos.record_app_thread(&server.config.codex_home, &wt, "thr-orphan").unwrap();

        // The app-server: the turn runs on and uses two more tools for whoever follows its thread.
        let listener = crate::app_server::TestListener::bind(&server.config.socket).unwrap();
        let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            loop {
                let stream = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                let seen_tx = seen_tx.clone();
                tokio::spawn(async move {
                    while let Some(Ok(Message::Text(text))) = ws.next().await {
                        let request: Value = serde_json::from_str(text.as_str()).unwrap();
                        let _ = seen_tx.send(request.clone());
                        let Some(id) = request.get("id").cloned() else { continue };
                        let method = request["method"].as_str().unwrap_or("").to_string();
                        let result = match method.as_str() {
                            "thread/turns/list" => json!({ "data": [{ "id": "turn-o1", "status": "inProgress" }] }),
                            _ => json!({}),
                        };
                        ws.send(Message::Text(json!({ "id": id, "result": result }).to_string().into())).await.unwrap();
                        let mut after = Vec::new();
                        if method == "thread/turns/list" {
                            for item in ["item-2", "item-3"] {
                                after.push(json!({ "method": "item/started", "params": { "threadId": "thr-orphan", "turnId": "turn-o1", "item": { "type": "commandExecution", "id": item } } }));
                                after.push(json!({ "method": "item/completed", "params": { "threadId": "thr-orphan", "turnId": "turn-o1", "item": { "type": "commandExecution", "id": item } } }));
                            }
                        }
                        if method == "turn/interrupt" {
                            after.push(json!({ "method": "turn/completed", "params": { "threadId": "thr-orphan", "turn": { "id": "turn-o1", "status": "interrupted" } } }));
                        }
                        for message in after {
                            ws.send(Message::Text(message.to_string().into())).await.unwrap();
                        }
                    }
                });
            }
        });

        // The only page sees the turn start and one tool, then closes.
        let shared = Arc::new(crate::relay::Shared::for_tab(101));
        let (upstream_tx, _upstream_rx) = tokio::sync::mpsc::unbounded_channel();
        for (method, params) in [
            ("turn/started", json!({ "threadId": "thr-orphan", "turn": { "id": "turn-o1" } })),
            ("item/started", json!({ "threadId": "thr-orphan", "turnId": "turn-o1", "item": { "type": "commandExecution", "id": "item-1" } })),
            ("item/completed", json!({ "threadId": "thr-orphan", "turnId": "turn-o1", "item": { "type": "commandExecution", "id": "item-1" } })),
        ] {
            crate::relay::handle_notification_repo_limits(&server, &shared, method, Some(&params), &upstream_tx);
        }
        server.chat_repos.forget_tab(101);
        sweep_full_access(&server).await;

        async fn next(seen: &mut tokio::sync::mpsc::UnboundedReceiver<Value>, method: &str) -> Value {
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let request = seen.recv().await.unwrap();
                    if request["method"] == method {
                        return request;
                    }
                }
            })
            .await
            .unwrap_or_else(|_| panic!("no {method} for a turn that no page follows"))
        }
        let steer = next(&mut seen, "turn/steer").await;
        assert_eq!(steer["params"]["expectedTurnId"], "turn-o1");
        probe.set_now_ms(161_000);
        let interrupt = next(&mut seen, "turn/interrupt").await;
        assert_eq!(interrupt["params"], json!({ "threadId": "thr-orphan", "turnId": "turn-o1" }));
        tokio::time::timeout(Duration::from_secs(10), async {
            while !server.chat_repos.watches.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the finished turn is not watched on");
    }

    /// What the stand-in app-server does wrong on one connection.
    #[derive(Clone, Copy, PartialEq)]
    enum Fault {
        /// Closes before the WebSocket handshake.
        NoHandshake,
        /// Refuses `thread/resume`.
        ResumeError,
        /// Never answers `thread/resume`.
        ResumeSilent,
        /// Refuses `thread/turns/list`; the thread is loaded.
        ListError,
        /// Refuses `thread/turns/list`; the thread is not loaded.
        ListErrorNotLoaded,
        /// Refuses `thread/turns/list` and `thread/loaded/list`.
        ListsError,
        /// Refuses the turn list and never answers the loaded-thread list.
        LoadedListSilent,
        /// Refuses the turn list and returns a first page without the watched thread.
        LoadedListFirstPage,
        /// Never answers `thread/turns/list`.
        ListSilent,
        /// Lists the turn before this one: the running one is not stored yet.
        ListBehind,
        /// Lists the turn before this one and never answers `thread/resume`.
        ListBehindResumeSilent,
        /// Lists the turn before this one and refuses `thread/resume`.
        ListBehindResumeError,
        /// As `ListBehindResumeError`, and the thread is loaded but idle: the turn is over.
        IdleListBehind,
        /// Refuses `thread/resume` and lists no turn; the thread is loaded but idle.
        IdleListEmpty,
        /// As `ListBehindResumeError`, and the thread is in `systemError`, which a running turn can be in too.
        SystemErrorListBehind,
        /// As `ListBehindResumeError`, and refuses `thread/read`.
        ListBehindReadError,
        /// Goes away with `turn/interrupt` unread.
        LosesInterrupt,
    }

    /// A Work turn `turn-r1` of thread `thr-r1` in a checkout, and a stand-in app-server for the server's own follower.
    struct Orphan {
        _s: Scratch,
        /// What goes wrong on the next connections, one for each; then nothing does.
        faults: Arc<Mutex<std::collections::VecDeque<Fault>>>,
        app_server: tokio::task::JoinHandle<()>,
        server: Arc<Server>,
        probe: Arc<StubProbe>,
        seen: tokio::sync::mpsc::UnboundedReceiver<Value>,
    }

    impl Orphan {
        /// As the app-server with a paginated thread: the live turn's `items`, the running command among them, come
        /// only in the full first page of `thread/resume`; `thread/turns/list` reads what is stored, not them.
        /// `between` is sent after the answer of `thread/resume`, `after` after that of `thread/turns/list`.
        async fn start(name: &str, settings: &str, items: Value, between: Vec<Value>, after: Vec<Value>) -> Self {
            use futures::SinkExt;
            use futures::StreamExt;
            use tokio_tungstenite::tungstenite::Message;

            let s = scratch(name);
            let bare = make_bare_repo(&s.dir, "org/widget");
            let (forge_url, _forge_handle) = start_fake_forge(json!([
                {
                    "full_name": "org/widget",
                    "default_branch": "main",
                    "updated_at": "2015-10-20T10:00:00Z",
                    "private": false,
                    "archived": false,
                    "mirror": false,
                    "permissions": { "pull": true, "push": true, "admin": true },
                    "clone_url": format!("file://{}", bare.display()),
                }
            ]))
            .await;
            let (server, probe) = test_server(&s.dir, Some(forge_url), true);
            probe.set_now_ms(100_000);
            std::fs::write(server.config.user_config.as_ref().unwrap(), format!("[chat_repos]\n{settings}\n")).unwrap();
            let cookie = owner_cookie(&server).await;
            let (_, open, _) = post_json(
                &server,
                &cookie,
                "/api/repos/open",
                json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
            )
            .await;
            let wt = PathBuf::from(open["cwd"].as_str().unwrap());
            server.chat_repos.record_app_thread(&server.config.codex_home, &wt, "thr-r1").unwrap();

            let listener = crate::app_server::TestListener::bind(&server.config.socket).unwrap();
            let (seen_tx, seen) = tokio::sync::mpsc::unbounded_channel::<Value>();
            let faults = Arc::new(Mutex::new(std::collections::VecDeque::new()));
            let next_faults = faults.clone();
            let app_server = tokio::spawn(async move {
                loop {
                    let stream = listener.accept().await.unwrap();
                    let fault: Option<Fault> = next_faults.lock().unwrap().pop_front();
                    if fault == Some(Fault::NoHandshake) {
                        continue;
                    }
                    let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                    let (seen_tx, items, between, after) = (seen_tx.clone(), items.clone(), between.clone(), after.clone());
                    tokio::spawn(async move {
                        while let Some(Ok(Message::Text(text))) = ws.next().await {
                            let request: Value = serde_json::from_str(text.as_str()).unwrap();
                            let _ = seen_tx.send(request.clone());
                            let Some(id) = request.get("id").cloned() else { continue };
                            let method = request["method"].as_str().unwrap_or("");
                            let refused = match fault {
                                Some(Fault::LosesInterrupt) if method == "turn/interrupt" => return,
                                Some(Fault::ResumeSilent | Fault::ListBehindResumeSilent) if method == "thread/resume" => continue,
                                Some(Fault::LoadedListSilent) if method == "thread/loaded/list" => continue,
                                Some(Fault::ListSilent) if method == "thread/turns/list" => continue,
                                Some(Fault::ListsError) => matches!(method, "thread/turns/list" | "thread/loaded/list"),
                                Some(Fault::ListBehindReadError) => matches!(method, "thread/resume" | "thread/read"),
                                Some(
                                    Fault::ResumeError
                                    | Fault::ListBehindResumeError
                                    | Fault::IdleListBehind
                                    | Fault::IdleListEmpty
                                    | Fault::SystemErrorListBehind,
                                ) => method == "thread/resume",
                                Some(Fault::ListError | Fault::ListErrorNotLoaded | Fault::LoadedListSilent | Fault::LoadedListFirstPage) => {
                                    method == "thread/turns/list"
                                }
                                _ => false,
                            };
                            if refused {
                                let error = json!({ "id": id, "error": { "code": -32603, "message": "failed to read thread" } });
                                ws.send(Message::Text(error.to_string().into())).await.unwrap();
                                continue;
                            }
                            let (result, then) = match method {
                                "thread/loaded/list" if fault == Some(Fault::LoadedListFirstPage) => {
                                    let result = if request["params"]["cursor"] == "later" {
                                        json!({ "data": ["thr-r1"], "nextCursor": null })
                                    } else {
                                        json!({ "data": ["another-thread"], "nextCursor": "later" })
                                    };
                                    (result, Vec::new())
                                }
                                "thread/loaded/list" => {
                                    let loaded = if fault == Some(Fault::ListErrorNotLoaded) { json!([]) } else { json!(["thr-r1"]) };
                                    (json!({ "data": loaded, "nextCursor": null }), Vec::new())
                                }
                                "thread/turns/list"
                                    if matches!(
                                        fault,
                                        Some(
                                            Fault::ListBehind
                                                | Fault::ListBehindResumeSilent
                                                | Fault::ListBehindResumeError
                                                | Fault::IdleListBehind
                                                | Fault::SystemErrorListBehind
                                                | Fault::ListBehindReadError
                                        )
                                    ) =>
                                {
                                    (json!({ "data": [{ "id": "turn-r0", "status": "completed" }] }), after.clone())
                                }
                                "thread/turns/list" if fault == Some(Fault::IdleListEmpty) => (json!({ "data": [] }), after.clone()),
                                "thread/read" => {
                                    let status = match fault {
                                        Some(Fault::IdleListBehind | Fault::IdleListEmpty) => json!({ "type": "idle" }),
                                        Some(Fault::SystemErrorListBehind) => json!({ "type": "systemError" }),
                                        _ => json!({ "type": "active", "activeFlags": [] }),
                                    };
                                    (json!({ "thread": { "id": "thr-r1", "status": status } }), Vec::new())
                                }
                                "thread/resume" => {
                                    let page = (request["params"]["initialTurnsPage"]["itemsView"] == "full")
                                        .then(|| json!({ "data": [{ "id": "turn-r1", "status": "inProgress", "items": items }] }));
                                    (json!({ "initialTurnsPage": page }), between.clone())
                                }
                                "thread/turns/list" => (json!({ "data": [{ "id": "turn-r1", "status": "inProgress" }] }), after.clone()),
                                _ => (json!({}), Vec::new()),
                            };
                            ws.send(Message::Text(json!({ "id": id, "result": result }).to_string().into())).await.unwrap();
                            for message in then {
                                ws.send(Message::Text(message.to_string().into())).await.unwrap();
                            }
                        }
                    });
                }
            });
            Orphan { _s: s, faults, app_server, server, probe, seen }
        }

        fn fail_next(&self, fault: Fault) {
            self.faults.lock().unwrap().push_back(fault);
        }

        /// One sweep, until its follower gave up: whether the turn is still watched, for the next sweep.
        async fn sweep_leaves_the_watch(&self) -> bool {
            sweep_full_access(&self.server).await;
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let owner = self.server.chat_repos.watches.lock().unwrap().get("turn-r1").map(|w| w.owner_tab);
                    if owner.is_none_or(|tab| tab == NO_TAB) {
                        return owner.is_some();
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the follower did not give up")
        }

        /// What the page on `tab` is told.
        fn page(&self, tab: u64, method: &str, params: Value) {
            let shared = crate::relay::Shared::for_tab(tab);
            let (upstream_tx, _upstream_rx) = tokio::sync::mpsc::unbounded_channel();
            self.server.observe_busy(tab, method, Some(&params));
            crate::relay::handle_notification_repo_limits(&self.server, &shared, method, Some(&params), &upstream_tx);
        }

        async fn request(&mut self, method: &str) -> Option<Value> {
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let request = self.seen.recv().await.unwrap();
                    if request["method"] == method {
                        return request;
                    }
                }
            })
            .await
            .ok()
        }

        /// Lets `ms` pass, again and again, until the turn is steered or about 8 s have gone.
        async fn steered_as_time_passes(&mut self, ms: u64) -> bool {
            let mut now = 100_000;
            for _ in 0..16 {
                now += ms;
                self.probe.set_now_ms(now);
                tokio::time::sleep(Duration::from_millis(500)).await;
                while let Ok(request) = self.seen.try_recv() {
                    if request["method"] == "turn/steer" {
                        return true;
                    }
                }
            }
            false
        }

        /// With `fault` on every connection, sweep after sweep: no steer before the answer limit, then the steer
        /// and, after the grace, the interrupt, both for the running turn.
        async fn is_held_to_its_bounds_under(&mut self, fault: Fault) {
            self.page(101, "turn/started", turn_started());
            self.server.forget_tab(101);
            self.fail_next(fault);
            assert!(self.sweep_leaves_the_watch().await, "the watch of a running turn is gone");
            assert!(self.not_steered().await, "steered before its limit");
            self.probe.set_now_ms(800_000);
            self.fail_next(fault);
            assert!(self.sweep_leaves_the_watch().await, "the watch of a running turn is gone");
            let steer = self.request("turn/steer").await.expect("no turn/steer while the turn list fails");
            assert_eq!(steer["params"]["expectedTurnId"], "turn-r1");
            self.probe.set_now_ms(870_000);
            self.fail_next(fault);
            assert!(self.sweep_leaves_the_watch().await, "the watch of a running turn is gone");
            let interrupt = self.request("turn/interrupt").await.expect("no turn/interrupt while the turn list fails");
            assert_eq!(interrupt["params"], json!({ "threadId": "thr-r1", "turnId": "turn-r1" }));
        }

        /// Whether the turn is left alone for three ticks of its follower.
        async fn not_steered(&mut self) -> bool {
            tokio::time::sleep(Duration::from_millis(2_500)).await;
            while let Ok(request) = self.seen.try_recv() {
                if request["method"] == "turn/steer" {
                    return false;
                }
            }
            true
        }
    }

    fn turn_started() -> Value {
        json!({ "threadId": "thr-r1", "turn": { "id": "turn-r1" } })
    }

    fn command(id: &str, status: &str) -> Value {
        json!({ "type": "commandExecution", "id": id, "status": status })
    }

    fn item_of_turn(method: &str, id: &str) -> Value {
        json!({ "method": method, "params": { "threadId": "thr-r1", "turnId": "turn-r1", "item": command(id, "inProgress") } })
    }

    /// Bug #6675: a command that ended while no page followed the turn does not run on in the watch.
    #[tokio::test]
    async fn a_command_that_ended_unfollowed_does_not_trip_the_command_bound() {
        let mut o = Orphan::start("orphan-ended", "work_command_seconds = 600", json!([command("cmd-a", "completed")]), vec![], vec![]).await;
        o.page(101, "turn/started", turn_started());
        o.page(101, "item/started", item_of_turn("item/started", "cmd-a")["params"].clone());
        o.server.forget_tab(101);
        sweep_full_access(&o.server).await;
        let resume = o.request("thread/resume").await.expect("the turn is followed");
        o.request("thread/turns/list").await.expect("the turn is read");
        tokio::time::sleep(Duration::from_millis(500)).await;
        o.probe.set_now_ms(800_000);
        assert!(o.not_steered().await, "a command that ended was held to its bound");
        // The whole history is not asked for with it.
        assert_eq!(resume["params"]["excludeTurns"], true);
    }

    /// Bug #6675: a command that started while no page followed the turn is bounded too.
    #[tokio::test]
    async fn a_command_that_started_unfollowed_is_bounded() {
        let settings = "work_command_seconds = 600\nwork_answer_seconds = 0";
        let mut o = Orphan::start("orphan-started", settings, json!([command("cmd-g", "inProgress")]), vec![], vec![]).await;
        o.page(101, "turn/started", turn_started());
        o.server.forget_tab(101);
        sweep_full_access(&o.server).await;
        assert!(o.steered_as_time_passes(700_000).await, "the running command has no bound");
    }

    /// Bug #6675: tool calls made while no page followed the turn count.
    #[tokio::test]
    async fn tool_calls_made_unfollowed_count() {
        let items = json!([{ "type": "userMessage", "id": "u" }, command("t1", "completed"), command("t2", "completed"), command("t3", "completed")]);
        let mut o = Orphan::start("orphan-tools", "work_tool_calls = 3", items, vec![], vec![]).await;
        o.page(101, "turn/started", turn_started());
        o.page(101, "item/started", item_of_turn("item/started", "t1")["params"].clone());
        o.server.forget_tab(101);
        sweep_full_access(&o.server).await;
        o.request("turn/steer").await.expect("the tool calls made with no page do not count");
    }

    /// Bug #6675: a tool call that the list and a notification both tell of is one call.
    #[tokio::test]
    async fn a_tool_call_told_twice_counts_once() {
        let items = json!([command("t1", "completed"), command("t2", "completed")]);
        let after = vec![item_of_turn("item/started", "t1"), item_of_turn("item/completed", "t1")];
        let mut o = Orphan::start("orphan-twice", "work_tool_calls = 3", items, vec![item_of_turn("item/started", "t2")], after).await;
        o.page(101, "turn/started", turn_started());
        o.page(101, "item/started", item_of_turn("item/started", "t1")["params"].clone());
        o.server.forget_tab(101);
        sweep_full_access(&o.server).await;
        o.request("thread/turns/list").await.expect("the turn is read");
        assert!(o.not_steered().await, "two tool calls were counted as three");
    }

    /// Bug #6675: what the app-server says between the resume and the turn list is not lost.
    #[tokio::test]
    async fn a_notification_before_the_turn_list_is_applied() {
        let settings = "work_command_seconds = 600\nwork_answer_seconds = 0";
        let mut o = Orphan::start("orphan-between", settings, json!([]), vec![item_of_turn("item/started", "cmd-late")], vec![]).await;
        o.page(101, "turn/started", turn_started());
        o.server.forget_tab(101);
        sweep_full_access(&o.server).await;
        assert!(o.steered_as_time_passes(700_000).await, "the command told of before the list has no bound");
    }

    /// Bug #6675: a turn that runs on keeps Night Shift's marker and the concurrency warning.
    #[tokio::test]
    async fn an_unfollowed_turn_stays_busy_until_it_ends() {
        let done = json!({ "method": "turn/completed", "params": { "threadId": "thr-r1", "turn": { "id": "turn-r1", "status": "completed" } } });
        let o = Orphan::start("orphan-busy", "", json!([]), vec![], vec![done]).await;
        o.page(101, "turn/started", turn_started());
        assert!(o.server.marker_path().exists());
        o.server.forget_tab(101);
        let marker = std::fs::read_to_string(o.server.marker_path()).expect("Night Shift sees no turn");
        assert!(marker.contains("thr-r1"));
        assert_eq!(o.server.chat_repos.running_threads.lock().unwrap().get("thr-r1"), Some(&true));
        sweep_full_access(&o.server).await;
        tokio::time::timeout(Duration::from_secs(10), async {
            while o.server.marker_path().exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the finished turn stays busy");
        assert_eq!(o.server.chat_repos.running_threads.lock().unwrap().get("thr-r1"), Some(&false));
    }

    /// Bug #6675: a command that another page saw end does not stay on the watch after the handover.
    #[tokio::test]
    async fn a_command_another_page_saw_end_is_gone_from_the_watch() {
        let o = Orphan::start("orphan-handover", "work_command_seconds = 600", json!([]), vec![], vec![]).await;
        o.page(101, "turn/started", turn_started());
        o.page(102, "turn/started", turn_started());
        // The second page reads ahead for one command and behind for the other.
        o.page(101, "item/started", item_of_turn("item/started", "cmd-x")["params"].clone());
        o.page(102, "item/completed", item_of_turn("item/completed", "cmd-x")["params"].clone());
        o.page(102, "item/completed", item_of_turn("item/completed", "cmd-y")["params"].clone());
        o.page(101, "item/started", item_of_turn("item/started", "cmd-y")["params"].clone());
        o.server.forget_tab(101);
        o.probe.set_now_ms(800_000);
        assert_eq!(o.server.chat_repos.check_watches_for_tab(102), vec![]);
    }

    /// Bug #6675: a command and a tool call that only the next owner saw start are on the watch it inherits.
    #[tokio::test]
    async fn an_item_another_page_saw_start_is_on_the_watch() {
        let settings = "work_command_seconds = 600\nwork_answer_seconds = 0\nwork_tool_calls = 2";
        let o = Orphan::start("orphan-inherit", settings, json!([]), vec![], vec![]).await;
        o.page(101, "turn/started", turn_started());
        o.page(102, "turn/started", turn_started());
        o.page(102, "item/started", item_of_turn("item/started", "cmd-p")["params"].clone());
        o.server.forget_tab(101);
        assert_eq!(o.server.chat_repos.check_watches_for_tab(102), vec![], "one tool call was counted twice");
        o.probe.set_now_ms(800_000);
        assert_eq!(o.server.chat_repos.check_watches_for_tab(102).len(), 1, "the running command has no bound");
    }

    /// Bug #6675: two pages that close at the same time leave the watch to the server, never to one of them.
    #[tokio::test]
    async fn pages_that_close_together_leave_the_watch_to_the_server() {
        let o = Orphan::start("orphan-together", "", json!([]), vec![], vec![]).await;
        let repos = &o.server.chat_repos;
        for round in 0..200 {
            o.page(101, "turn/started", turn_started());
            o.page(102, "turn/started", turn_started());
            std::thread::scope(|scope| {
                // The first page has looked for a successor and waits for the watches; the second then closes.
                let watches = repos.watches.lock().unwrap();
                let first = scope.spawn(|| repos.forget_tab(101));
                std::thread::sleep(Duration::from_millis(3));
                drop(watches);
                repos.forget_tab(102);
                first.join().unwrap();
            });
            let owner = repos.watches.lock().unwrap()["turn-r1"].owner_tab;
            assert_eq!(owner, NO_TAB, "round {round}: the watch belongs to page {owner}, which closed");
            repos.remove_turn_watch(Some("turn-r1"), "thr-r1");
        }
    }

    /// Bug #6675: a connection that fails does not show that the turn ended; the next sweep follows it.
    #[tokio::test]
    async fn a_failed_connection_keeps_the_watch() {
        let mut o = Orphan::start("orphan-handshake", "work_answer_seconds = 600", json!([]), vec![], vec![]).await;
        o.page(101, "turn/started", turn_started());
        o.server.forget_tab(101);
        o.fail_next(Fault::NoHandshake);
        assert!(o.sweep_leaves_the_watch().await, "one failed handshake ended the watch of a running turn");
        sweep_full_access(&o.server).await;
        assert!(o.steered_as_time_passes(700_000).await, "the turn has no bound after a failed handshake");
    }

    /// Repeated connection refusals do not establish that the independently started server exited.
    #[tokio::test]
    async fn repeated_connection_refusals_do_not_end_an_orphaned_watch() {
        let mut o = Orphan::start("orphan-disconnected", "", json!([]), vec![], vec![]).await;
        o.page(101, "turn/started", turn_started());
        o.server.forget_tab(101);
        o.app_server.abort();
        let _ = (&mut o.app_server).await;
        for _ in 0..3 {
            assert!(o.sweep_leaves_the_watch().await, "a refused connection was treated as a confirmed exit");
        }
    }

    /// Bug #6675: an app-server child of this process that exited took its turns with it: the watch ends and
    /// the thread is no longer busy.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_confirmed_app_server_exit_ends_an_orphaned_watch() {
        let mut o = Orphan::start("orphan-exited", "", json!([]), vec![], vec![]).await;
        o.page(101, "turn/started", turn_started());
        o.server.forget_tab(101);
        o.app_server.abort();
        let _ = (&mut o.app_server).await;
        o.server.app_server.adopt_exited_child().await;
        assert!(!o.sweep_leaves_the_watch().await, "the watch of an exited app-server stays");
        sweep_full_access(&o.server).await; // writes the busy marker from the watches left
        assert!(!o.server.marker_path().exists(), "the thread stays busy");
    }

    /// Bug #6675: an error of the turn list does not show that the turn ended.
    #[tokio::test]
    async fn a_refused_turn_list_keeps_the_watch_of_a_loaded_thread() {
        let mut o = Orphan::start("orphan-list", "work_answer_seconds = 600", json!([]), vec![], vec![]).await;
        o.page(101, "turn/started", turn_started());
        o.server.forget_tab(101);
        o.fail_next(Fault::ListError);
        assert!(o.sweep_leaves_the_watch().await, "a refused turn list ended the watch of a running turn");
        sweep_full_access(&o.server).await;
        assert!(o.steered_as_time_passes(700_000).await, "the turn has no bound after a refused turn list");
    }

    /// Bug #6675: a turn list that is refused on every sweep does not free the turn of its bounds.
    #[tokio::test]
    async fn a_turn_list_refused_every_time_still_holds_the_bounds() {
        let mut o = Orphan::start("orphan-list-ever", "work_answer_seconds = 600", json!([]), vec![], vec![]).await;
        o.is_held_to_its_bounds_under(Fault::ListError).await;
    }

    /// Bug #6675: nor when the list of loaded threads is refused with it.
    #[tokio::test]
    async fn both_lists_refused_every_time_still_hold_the_bounds() {
        let mut o = Orphan::start("orphan-lists-ever", "work_answer_seconds = 600", json!([]), vec![], vec![]).await;
        o.is_held_to_its_bounds_under(Fault::ListsError).await;
    }

    /// Bug #6675: nor when the turn list is never answered.
    #[tokio::test]
    async fn a_turn_list_never_answered_still_holds_the_bounds() {
        let mut o = Orphan::start("orphan-list-silent", "work_answer_seconds = 600", json!([]), vec![], vec![]).await;
        o.is_held_to_its_bounds_under(Fault::ListSilent).await;
    }

    #[tokio::test]
    async fn an_unanswered_loaded_thread_list_still_holds_the_bounds() {
        let mut o = Orphan::start("orphan-loaded-silent", "work_answer_seconds = 600", json!([]), vec![], vec![]).await;
        o.is_held_to_its_bounds_under(Fault::LoadedListSilent).await;
    }

    #[tokio::test]
    async fn a_thread_missing_from_an_incomplete_loaded_page_keeps_its_bounds() {
        let mut o = Orphan::start("orphan-loaded-next", "work_answer_seconds = 600", json!([]), vec![], vec![]).await;
        o.is_held_to_its_bounds_under(Fault::LoadedListFirstPage).await;
    }

    #[tokio::test]
    async fn an_unanswered_resume_still_holds_the_bounds() {
        let mut o = Orphan::start("orphan-resume-silent", "work_answer_seconds = 600", json!([]), vec![], vec![]).await;
        o.is_held_to_its_bounds_under(Fault::ResumeSilent).await;
    }

    /// Bug #6675: a list that ends with an older turn shows an end only beside the answer of the resume, which
    /// alone has a turn that is not stored yet.
    #[tokio::test]
    async fn an_older_listed_turn_without_an_answered_resume_still_holds_the_bounds() {
        for (name, fault) in
            [("orphan-behind-silent", Fault::ListBehindResumeSilent), ("orphan-behind-refused", Fault::ListBehindResumeError)]
        {
            let mut o = Orphan::start(name, "work_answer_seconds = 600", json!([]), vec![], vec![]).await;
            o.is_held_to_its_bounds_under(fault).await;
        }
    }

    /// Bug #6675: a turn whose end was missed is not watched for ever while every resume is refused: its thread is
    /// still loaded, but idle.
    #[tokio::test]
    async fn a_finished_turn_of_an_idle_loaded_thread_ends_the_watch_while_the_resume_is_refused() {
        for (name, fault) in [("orphan-idle-behind", Fault::IdleListBehind), ("orphan-idle-empty", Fault::IdleListEmpty)] {
            let o = Orphan::start(name, "", json!([]), vec![], vec![]).await;
            o.page(101, "turn/started", turn_started());
            o.server.forget_tab(101);
            o.fail_next(fault);
            assert!(!o.sweep_leaves_the_watch().await, "{name}: a finished turn stays watched");
        }
    }

    /// Bug #6675: a thread status that does not show the end of the turn keeps its bounds.
    #[tokio::test]
    async fn a_thread_status_that_shows_no_end_still_holds_the_bounds() {
        for (name, fault) in
            [("orphan-status-error", Fault::SystemErrorListBehind), ("orphan-status-refused", Fault::ListBehindReadError)]
        {
            let mut o = Orphan::start(name, "work_answer_seconds = 600", json!([]), vec![], vec![]).await;
            o.is_held_to_its_bounds_under(fault).await;
        }
    }

    /// Bug #6675: with the turn list refused, the tool calls of the resume and of the notifications after it count.
    #[tokio::test]
    async fn tool_calls_count_while_the_turn_list_is_refused() {
        let items = json!([command("t1", "completed"), command("t2", "completed")]);
        let between = vec![item_of_turn("item/started", "t3")];
        let mut o = Orphan::start("orphan-list-tools", "work_tool_calls = 3", items, between, vec![]).await;
        o.page(101, "turn/started", turn_started());
        o.server.forget_tab(101);
        o.fail_next(Fault::ListError);
        assert!(o.sweep_leaves_the_watch().await, "the watch of a running turn is gone");
        o.request("turn/steer").await.expect("no turn/steer for three tool calls");
    }

    /// Bug #6675: with the thread not loaded no turn of it runs, whatever the turn list says.
    #[tokio::test]
    async fn a_refused_turn_list_of_a_thread_not_loaded_ends_the_watch() {
        let o = Orphan::start("orphan-unloaded", "", json!([]), vec![], vec![]).await;
        o.page(101, "turn/started", turn_started());
        o.server.forget_tab(101);
        o.fail_next(Fault::ListErrorNotLoaded);
        assert!(!o.sweep_leaves_the_watch().await, "a thread that is not loaded stays watched");
    }

    /// Bug #6675: without the resume no notification comes, so the follower tries again.
    #[tokio::test]
    async fn a_refused_resume_is_tried_again() {
        let mut o = Orphan::start("orphan-resume", "", json!([]), vec![], vec![]).await;
        o.page(101, "turn/started", turn_started());
        o.server.forget_tab(101);
        o.fail_next(Fault::ResumeError);
        assert!(o.sweep_leaves_the_watch().await, "a refused resume ended the watch of a running turn");
        o.request("thread/resume").await.expect("the first resume");
        sweep_full_access(&o.server).await;
        o.request("thread/resume").await.expect("the resume is not tried again");
    }

    /// Bug #6675: an app-server that refuses every resume does not free the turn of its bounds.
    #[tokio::test]
    async fn a_refused_resume_still_holds_the_bounds() {
        let mut o = Orphan::start("orphan-deaf", "work_answer_seconds = 600", json!([]), vec![], vec![]).await;
        o.page(101, "turn/started", turn_started());
        o.server.forget_tab(101);
        for (now, expected) in [(800_000, "turn/steer"), (870_000, "turn/interrupt")] {
            o.probe.set_now_ms(now);
            o.fail_next(Fault::ResumeError);
            assert!(o.sweep_leaves_the_watch().await);
            assert!(o.request(expected).await.is_some(), "no {expected} while the resume is refused");
        }
    }

    /// Bug #6675: a running turn that is not stored yet is known from the resume.
    #[tokio::test]
    async fn a_running_turn_missing_from_the_list_is_followed() {
        let mut o = Orphan::start("orphan-behind", "work_answer_seconds = 600", json!([]), vec![], vec![]).await;
        o.page(101, "turn/started", turn_started());
        o.server.forget_tab(101);
        o.fail_next(Fault::ListBehind);
        sweep_full_access(&o.server).await;
        assert!(o.steered_as_time_passes(700_000).await, "a turn that is not stored yet has no bound");
    }

    /// Bug #6675: an interrupt lost with the connection is sent again.
    #[tokio::test]
    async fn an_interrupt_lost_with_the_connection_is_sent_again() {
        let mut o = Orphan::start("orphan-interrupt", "work_tool_calls = 1", json!([]), vec![], vec![]).await;
        o.page(101, "turn/started", turn_started());
        o.page(101, "item/started", item_of_turn("item/started", "t1")["params"].clone());
        o.server.forget_tab(101);
        o.probe.set_now_ms(161_000);
        o.fail_next(Fault::LosesInterrupt);
        assert!(o.sweep_leaves_the_watch().await);
        o.request("turn/interrupt").await.expect("the first interrupt");
        sweep_full_access(&o.server).await;
        o.request("turn/interrupt").await.expect("the lost interrupt is not sent again");
    }

    /// Bug #6675: the same when the page that was to send the interrupt closes and another page follows.
    #[tokio::test]
    async fn an_interrupt_of_a_closing_page_is_sent_by_the_next() {
        let o = Orphan::start("orphan-interrupt-page", "work_tool_calls = 1", json!([]), vec![], vec![]).await;
        o.page(101, "turn/started", turn_started());
        o.page(102, "turn/started", turn_started());
        o.page(101, "item/started", item_of_turn("item/started", "t1")["params"].clone());
        o.probe.set_now_ms(161_000);
        assert_eq!(o.server.chat_repos.check_watches_for_tab(101).len(), 1);
        o.server.forget_tab(101);
        let again = o.server.chat_repos.check_watches_for_tab(102);
        assert!(matches!(again.as_slice(), [(_, _, crate::repo_limits::RepoVerdict::Interrupt(_))]), "{again:?}");
        assert_eq!(o.server.chat_repos.check_watches_for_tab(102), vec![], "one interrupt for each page");
    }

    #[tokio::test]
    async fn turn_watches_do_not_duplicate_steers_and_outlive_their_tabs() {
        let s = scratch("watch-handover");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, _forge_handle) = start_fake_forge(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": false,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]))
        .await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            server.config.user_config.as_ref().unwrap(),
            "[chat_repos]\nwork_tool_calls = 2\n",
        )
        .unwrap();
        let cookie = owner_cookie(&server).await;

        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());
        server
            .chat_repos
            .record_app_thread(&server.config.codex_home, &wt, "thr-watch-1")
            .unwrap();

        let shared1 = Arc::new(crate::relay::Shared::for_tab(101));
        let shared2 = Arc::new(crate::relay::Shared::for_tab(102));
        let (tx1, mut rx1) = tokio::sync::mpsc::unbounded_channel();
        let (tx2, mut rx2) = tokio::sync::mpsc::unbounded_channel();

        // 1. Both tabs observe turn/started and 2 tool calls for turn-w1: only tab 1 sends steer.
        let start_w1 = json!({ "threadId": "thr-watch-1", "turn": { "id": "turn-w1" } });
        crate::relay::handle_notification_repo_limits(&server, &shared1, "turn/started", Some(&start_w1), &tx1);
        crate::relay::handle_notification_repo_limits(&server, &shared2, "turn/started", Some(&start_w1), &tx2);

        for i in 1..=2 {
            let item = json!({
                "threadId": "thr-watch-1",
                "turnId": "turn-w1",
                "item": { "id": format!("tool-{i}"), "type": "applyPatch" }
            });
            crate::relay::handle_notification_repo_limits(&server, &shared1, "item/started", Some(&item), &tx1);
            crate::relay::handle_notification_repo_limits(&server, &shared2, "item/started", Some(&item), &tx2);
        }
        assert!(rx1.try_recv().is_ok(), "owner tab 1 must send turn/steer");
        assert!(rx1.try_recv().is_err(), "owner tab 1 must not send a second steer");
        assert!(rx2.try_recv().is_err(), "observer tab 2 must not duplicate turn/steer");

        // Complete turn-w1.
        let end_w1 = json!({ "threadId": "thr-watch-1", "turn": { "id": "turn-w1", "status": "completed" } });
        crate::relay::handle_notification_repo_limits(&server, &shared1, "turn/completed", Some(&end_w1), &tx1);

        // 2. Start turn-w2 on tab 1 while tab 2 is also connected to thr-watch-1; close tab 1 ->
        // watch is handed over to tab 2, and when tab 2 closes with no other tab left, an
        // `unbounded` notice is recorded.
        let start_w2 = json!({ "threadId": "thr-watch-1", "turn": { "id": "turn-w2" } });
        crate::relay::handle_notification_repo_limits(&server, &shared1, "turn/started", Some(&start_w2), &tx1);
        crate::relay::handle_notification_repo_limits(&server, &shared2, "turn/started", Some(&start_w2), &tx2);

        server.chat_repos.forget_tab(shared1.tab_id);
        assert!(server.chat_repos.take_notices().is_empty(), "handover to tab 2 must not emit unbounded");

        // Tab 2 now owns the watch and steers after 2 tool calls.
        for i in 1..=2 {
            let item = json!({
                "threadId": "thr-watch-1",
                "turnId": "turn-w2",
                "item": { "id": format!("tool2-{i}"), "type": "applyPatch" }
            });
            crate::relay::handle_notification_repo_limits(&server, &shared2, "item/started", Some(&item), &tx2);
        }
        assert!(rx2.try_recv().is_ok(), "tab 2 must send turn/steer after handover");

        // Now close tab 2 while turn-w2 is still active and no tab remains -> the server keeps the watch.
        server.chat_repos.forget_tab(shared2.tab_id);
        assert!(server.chat_repos.take_notices().is_empty());
        assert_eq!(server.chat_repos.watches.lock().unwrap()["turn-w2"].owner_tab, NO_TAB);
    }

    #[tokio::test]
    async fn run_git_times_out_kills_hung_command_and_names_subcommand_without_secrets() {
        assert_eq!(SystemHostProbe.git_timeout("clone"), Duration::from_secs(300));
        assert_eq!(SystemHostProbe.git_timeout("fetch"), Duration::from_secs(300));
        assert_eq!(SystemHostProbe.git_timeout("push"), Duration::from_secs(300));
        assert_eq!(SystemHostProbe.git_timeout("status"), Duration::from_secs(60));

        let s = scratch("git-timeout");
        let (server, probe) = test_server(&s.dir, None, true);
        probe.set_git_timeout_ms(100);

        // Start a TCP listener that accepts a connection and never replies so `git fetch` hangs.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let _hold = tokio::spawn(async move {
            if let Ok((_sock, _)) = listener.accept().await {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });

        let secret_url = format!("http://127.0.0.1:{port}/{TEST_TOKEN}/org/widget.git");
        // `ls-remote` needs no repository, so it reaches the silent listener and hangs there.
        let err = run_git(&server, None, &["ls-remote", &secret_url], false)
            .await
            .expect_err("expected hung git ls-remote to time out");
        assert!(err.contains("git ls-remote timed out"), "unexpected error: {err}");
        assert!(!err.contains(TEST_TOKEN), "timeout error must never contain argument secrets: {err}");
    }

    #[tokio::test]
    async fn diff_output_is_capped_at_1_mib_and_untracked_files_over_8_mib_are_not_diffed() {
        let s = scratch("diff-caps");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, _forge_handle) = start_fake_forge(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": false,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]))
        .await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        let cookie = owner_cookie(&server).await;

        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let thread = open["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());

        // 1. Tracked file diff > 1 MiB is capped and ends with `(cut: open the file to see all)`.
        let line = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ\n";
        let big_tracked = line.repeat((MAX_DIFF_OUTPUT_BYTES / line.len()) + 500);
        std::fs::write(wt.join("README.md"), big_tracked).unwrap();

        let (st, diff_res, body) = get_json(
            &server,
            &cookie,
            &format!("/api/repos/diff?thread={thread}&scope=uncommitted&path=README.md"),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let diff_str = diff_res["diff"].as_str().unwrap();
        assert!(diff_str.ends_with("(cut: open the file to see all)"));
        assert!(diff_str.len() <= MAX_DIFF_OUTPUT_BYTES + DIFF_CUT_SUFFIX.len());

        // 2. Untracked file > 8 MiB is not diffed and answers `(cut: open the file to see all)`.
        let giant = std::fs::File::create(wt.join("giant.txt")).unwrap();
        giant.set_len(MAX_UNTRACKED_STAT_BYTES + 10).unwrap();
        let (st, giant_res, body) = get_json(
            &server,
            &cookie,
            &format!("/api/repos/diff?thread={thread}&scope=uncommitted&path=giant.txt"),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(giant_res["diff"], "(cut: open the file to see all)");
    }

    /// #5404: opening a checkout, cleaning one up and looking for a branch leave the git data of every other
    /// worktree alone, also of one whose folder is elsewhere for now.
    #[tokio::test]
    async fn a_moved_checkout_keeps_its_git_data() {
        let s = scratch("moved-checkout");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (server, _probe) = test_server(&s.dir, None, true);
        let forge_repo = ForgeRepo {
            repo: "org/widget".to_string(),
            default_branch: "main".to_string(),
            pushed_at: String::new(),
            private: false,
            archived: false,
            mirror: false,
            read_only: false,
            clone_url: format!("file://{}", bare.display()),
            public_url: None,
        };
        let base = s.dir.join("base.git");
        sync_base_clone(&server, &base, &forge_repo).await.unwrap();
        let listed = || async { run_git_checked(&server, Some(&base), &["worktree", "list", "--porcelain"], false).await.unwrap() };

        let (own, away) = (s.dir.join("own"), s.dir.join("away"));
        ensure_worktree(&server, &base, &own, "own", &forge_repo, None).await.unwrap();
        git_sync(&own, &["-c", "user.name=dev", "-c", "user.email=dev@127.0.0.1", "commit", "-q", "--allow-empty", "-m", "only here"]);
        let commit = worktree_head(&server, &own).await.unwrap();
        std::fs::rename(&own, &away).unwrap();

        // A checkout whose folder was deleted is made again on its branch.
        let checkout = s.dir.join("checkout");
        ensure_worktree(&server, &base, &checkout, "c1", &forge_repo, Some("phone/c1")).await.unwrap();
        std::fs::remove_dir_all(&checkout).unwrap();
        ensure_worktree(&server, &base, &checkout, "c1", &forge_repo, Some("phone/c1")).await.unwrap();
        assert!(checkout.join("README.md").exists());
        assert!(listed().await.contains(&commit), "opening a checkout dropped the moved one");

        assert!(!is_branch_checked_out_in_other_worktree(&server, &base, &checkout, "main").await.unwrap());
        assert!(listed().await.contains(&commit), "looking for a branch dropped the moved checkout");

        // Also one whose `.git` is broken, which git refuses to remove.
        std::fs::remove_file(checkout.join(".git")).unwrap();
        cleanup_losing_worktree(&server, &base, &checkout, Some("phone/c1")).await;
        assert!(!checkout.exists());
        let left = listed().await;
        assert!(!left.contains("phone/c1"), "{left}");
        assert!(left.contains(&commit), "cleaning up a checkout dropped the moved one: {left}");

        std::fs::rename(&away, &own).unwrap();
        assert_eq!(worktree_head(&server, &own).await.unwrap(), commit);
    }

    /// #5404: git finds a missing folder by its real path only, and resolves a link on the way to it only
    /// while the parent is there (a home under a linked folder, as `/var` is on macOS).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_checkout_under_a_linked_folder_is_made_again_without_its_parent() {
        let s = scratch("linked-checkout");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (server, _probe) = test_server(&s.dir, None, true);
        let forge_repo = ForgeRepo {
            repo: "org/widget".to_string(),
            default_branch: "main".to_string(),
            pushed_at: String::new(),
            private: false,
            archived: false,
            mirror: false,
            read_only: false,
            clone_url: format!("file://{}", bare.display()),
            public_url: None,
        };
        let base = s.dir.join("base.git");
        sync_base_clone(&server, &base, &forge_repo).await.unwrap();
        std::fs::create_dir(s.dir.join("real")).unwrap();
        std::os::unix::fs::symlink("real", s.dir.join("link")).unwrap();

        let checkout = s.dir.join("link/worktrees/c1");
        ensure_worktree(&server, &base, &checkout, "c1", &forge_repo, Some("phone/c1")).await.unwrap();
        std::fs::remove_dir_all(s.dir.join("link/worktrees")).unwrap();
        ensure_worktree(&server, &base, &checkout, "c1", &forge_repo, Some("phone/c1")).await.unwrap();
        assert!(checkout.join("README.md").exists());
    }

    #[tokio::test]
    async fn ensure_worktree_refuses_existing_non_worktree_folder_without_deleting_it() {
        let s = scratch("worktree-preserve");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (server, _probe) = test_server(&s.dir, None, true);

        let non_wt = s.dir.join("existing-folder");
        std::fs::create_dir_all(&non_wt).unwrap();
        let precious = non_wt.join("precious.txt");
        std::fs::write(&precious, "do not delete me\n").unwrap();

        let forge_repo = ForgeRepo {
            repo: "org/widget".to_string(),
            default_branch: "main".to_string(),
            pushed_at: String::new(),
            private: false,
            archived: false,
            mirror: false,
            read_only: false,
            clone_url: format!("file://{}", bare.display()),
            public_url: None,
        };
        let err = ensure_worktree(&server, &bare, &non_wt, "deadbeef", &forge_repo, None)
            .await
            .expect_err("expected refusal when checkout folder exists without .git");
        assert_eq!(
            err,
            "the checkout folder exists but is not a worktree; remove it at the node"
        );
        assert!(precious.exists(), "ensure_worktree must never delete an existing folder");
    }

    #[tokio::test]
    async fn refused_mutation_requests_do_not_consume_confirmation_nonce() {
        let s = scratch("nonce-preserved-on-refusal");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, _forge_handle) = start_fake_forge(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": true,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]))
        .await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            s.dir.join("user/.gitconfig"),
            "[user]\n\tname = owner\n\temail = owner@127.0.0.1\n",
        )
        .unwrap();
        let cookie = owner_cookie(&server).await;

        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let thread = open["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());
        std::fs::write(wt.join("edit.txt"), "hello\n").unwrap();

        // 1. Empty commit message is refused with 400 and does NOT consume `c_nonce`.
        let c_nonce = get_nonce(&server, &cookie, &thread, "commit").await;
        let (st, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "   ", "confirm": c_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Using the same `c_nonce` with a valid message now succeeds!
        let (st, _, body) = post_json(
            &server,
            &cookie,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "valid message with same nonce", "confirm": c_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");

        // 2. Refused `/api/repos/main` (not in allow_main) does NOT consume `m_nonce`.
        let m_nonce = get_nonce(&server, &cookie, &thread, "main").await;
        let (st, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/main",
            json!({ "thread": thread, "confirm": m_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        std::fs::write(
            server.config.user_config.as_ref().unwrap(),
            "[chat_repos]\nallow_main = [\"org/widget\"]\n",
        )
        .unwrap();
        let (st, _, body) = post_json(
            &server,
            &cookie,
            "/api/repos/main",
            json!({ "thread": thread, "confirm": m_nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
    }

    /// Ending Full Access takes the checkout's loaded threads back to their sandbox at once and
    /// interrupts a turn still running, over a connection of its own to the app-server.
    #[tokio::test]
    async fn ending_full_access_resets_the_threads_sandbox_and_interrupts_a_running_turn() {
        use futures::SinkExt;
        use futures::StreamExt;
        use tokio_tungstenite::tungstenite::Message;

        let s = scratch("full-access-reset");
        let (server, _probe) = test_server(&s.dir, None, true);
        let listener = crate::app_server::TestListener::bind(&server.config.socket).unwrap();
        let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(Message::Text(text))) = ws.next().await {
                let request: Value = serde_json::from_str(text.as_str()).unwrap();
                let _ = seen_tx.send(request.clone());
                let Some(id) = request.get("id").cloned() else { continue };
                // A notification in between is skipped by the reader.
                ws.send(Message::Text(json!({ "method": "thread/status/changed", "params": {} }).to_string().into()))
                    .await
                    .unwrap();
                let result = match request["method"].as_str().unwrap() {
                    "thread/turns/list" if request["params"]["threadId"] == "app-run" => {
                        json!({ "data": [{ "id": "turn-9", "status": "inProgress" }] })
                    }
                    "thread/turns/list" => json!({ "data": [{ "id": "turn-1", "status": "completed" }] }),
                    _ => json!({}),
                };
                ws.send(Message::Text(json!({ "id": id, "result": result }).to_string().into())).await.unwrap();
            }
        });

        let record = CheckoutRecord {
            thread: "deadbeef".to_string(),
            repo: "org/widget".to_string(),
            bridge: "telegram".to_string(),
            chat: "c1".to_string(),
            device: "telegram-app".to_string(),
            dir: s.dir.join("checkout").to_string_lossy().into_owned(),
            branch: Some("phone/deadbeef".to_string()),
            base: "main".to_string(),
            app_threads: vec!["app-idle".to_string(), "app-run".to_string()],
            read_only: false,
            created: 1,
            last_used: 1,
        };
        let checkout = s.dir.join("checkout");
        std::fs::create_dir_all(&checkout).unwrap();
        reset_checkout_sandbox(&server, &record, &checkout, None).await;

        let mut methods = Vec::new();
        while let Ok(request) = seen.try_recv() {
            if request["method"] == "thread/settings/update" {
                // The user's workspace sandbox, as the next turn's: the network stays on (absent
                // from config.toml counts as on, as the launcher writes it).
                assert_eq!(
                    request["params"]["sandboxPolicy"],
                    json!({ "type": "workspaceWrite", "writableRoots": [], "networkAccess": true, "excludeTmpdirEnvVar": false, "excludeSlashTmp": false }),
                    "{request}"
                );
            }
            if request["method"] == "turn/interrupt" {
                assert_eq!(request["params"], json!({ "threadId": "app-run", "turnId": "turn-9" }));
            }
            methods.push(format!("{} {}", request["method"].as_str().unwrap(), request["params"]["threadId"].as_str().unwrap_or("")));
        }
        assert_eq!(
            methods,
            vec![
                "initialize ",
                "initialized ",
                "thread/settings/update app-idle",
                "thread/turns/list app-idle",
                "thread/settings/update app-run",
                "thread/turns/list app-run",
                "turn/interrupt app-run",
            ]
        );
    }

    /// Turning `[chat_repos] full_access` off at the node ends a grant at the next sweep, with no
    /// request in between: the checkout's threads get their sandbox back, a turn started before the
    /// grant was dropped is interrupted and one started after it (with the sandbox) runs on. A
    /// sweep while the grant still stands connects to nothing.
    #[tokio::test]
    async fn the_sweep_ends_full_access_the_node_turned_off_without_a_request() {
        use futures::SinkExt;
        use futures::StreamExt;
        use tokio_tungstenite::tungstenite::Message;

        let s = scratch("full-access-sweep");
        let (server, probe) = test_server(&s.dir, None, true);
        let listener = crate::app_server::TestListener::bind(&server.config.socket).unwrap();
        let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(Message::Text(text))) = ws.next().await {
                let request: Value = serde_json::from_str(text.as_str()).unwrap();
                let _ = seen_tx.send(request.clone());
                let Some(id) = request.get("id").cloned() else { continue };
                let result = match (request["method"].as_str().unwrap(), request["params"]["threadId"].as_str()) {
                    ("thread/turns/list", Some("app-old")) => {
                        json!({ "data": [{ "id": "turn-old", "status": "inProgress", "startedAt": 1_000 }] })
                    }
                    ("thread/turns/list", _) => {
                        json!({ "data": [{ "id": "turn-new", "status": "inProgress", "startedAt": 2_000 }] })
                    }
                    _ => json!({}),
                };
                ws.send(Message::Text(json!({ "id": id, "result": result }).to_string().into())).await.unwrap();
            }
        });

        let checkout = s.dir.join("checkout");
        std::fs::create_dir_all(&checkout).unwrap();
        let record = CheckoutRecord {
            thread: "deadbeef".to_string(),
            repo: "org/widget".to_string(),
            bridge: "telegram".to_string(),
            chat: "c1".to_string(),
            device: "telegram-app".to_string(),
            dir: checkout.to_string_lossy().into_owned(),
            branch: Some("phone/deadbeef".to_string()),
            base: "main".to_string(),
            app_threads: vec!["app-old".to_string(), "app-new".to_string()],
            read_only: false,
            created: 1,
            last_used: 1,
        };
        save_index(&server.config.codex_home, std::slice::from_ref(&record)).unwrap();
        let user_config = server.config.user_config.clone().unwrap();
        std::fs::write(&user_config, "[chat_repos]\nfull_access = true\n").unwrap();
        server.chat_repos.grant_full_access("deadbeef");

        sweep_full_access(&server).await;
        assert!(server.chat_repos.is_full_access_granted("deadbeef"));
        assert!(seen.try_recv().is_err(), "a grant that stands is left alone");

        // The node turns it off (`ragon chat repos full-access off` writes the file); nothing asks.
        std::fs::write(&user_config, "[chat_repos]\nfull_access = false\n").unwrap();
        probe.set_now_secs(1_500);
        sweep_full_access(&server).await;
        assert!(!server.chat_repos.is_full_access_granted("deadbeef"));
        assert!(server.chat_repos.take_sandbox_resets_due().is_empty());

        let mut methods = Vec::new();
        while let Ok(request) = seen.try_recv() {
            methods.push(format!("{} {}", request["method"].as_str().unwrap(), request["params"]["threadId"].as_str().unwrap_or("")));
        }
        assert_eq!(
            methods,
            vec![
                "initialize ",
                "initialized ",
                "thread/settings/update app-old",
                "thread/turns/list app-old",
                "turn/interrupt app-old",
                "thread/settings/update app-new",
                "thread/turns/list app-new",
            ]
        );
    }

    /// A grant dropped anywhere (the air gap seen on at a turn, the workspace route, the setting
    /// seen off) leaves its checkout due for a reset once, at the Unix second it was dropped; one
    /// never held leaves nothing.
    #[test]
    fn a_dropped_grant_leaves_its_checkout_due_for_a_sandbox_reset() {
        let repos = ChatRepos::new();
        let probe = StubProbe::new(500 * GB, false);
        probe.set_now_secs(42);
        repos.set_probe(probe.clone());

        repos.revoke_full_access("never");
        assert!(repos.take_sandbox_resets_due().is_empty());

        repos.grant_full_access("aaaa0001");
        repos.revoke_full_access("aaaa0001");
        probe.set_now_secs(50);
        repos.grant_full_access("aaaa0001");
        repos.grant_full_access("bbbb0002");
        repos.clear_full_access();
        let mut due = repos.take_sandbox_resets_due();
        due.sort();
        assert_eq!(due, vec![("aaaa0001".to_string(), 42), ("bbbb0002".to_string(), 50)]);
        assert!(repos.take_sandbox_resets_due().is_empty());

        repos.grant_full_access("cccc0003");
        repos.revoke_full_access("cccc0003");
        assert_eq!(repos.take_sandbox_reset_due("cccc0003"), Some(50));
        assert!(repos.take_sandbox_resets_due().is_empty());
    }

    #[tokio::test]
    async fn first_live_repo_call_counts_without_charging_inherited_tokens() {
        let s = scratch("first-live-repo-call");
        let (server, probe) = test_server(&s.dir, None, true);
        probe.set_now_secs(1_700_000_000);
        let checkout = root_dir(&server.config.codex_home).join("checkout");
        std::fs::create_dir_all(&checkout).unwrap();
        let record = CheckoutRecord {
            thread: "checkout".into(),
            repo: "org/widget".into(),
            bridge: "signal".into(),
            chat: "c1".into(),
            device: "owner".into(),
            dir: checkout.to_string_lossy().into_owned(),
            branch: None,
            base: "main".into(),
            app_threads: ["fresh", "fork", "fork-replayed"].map(str::to_string).to_vec(),
            read_only: false,
            created: 1,
            last_used: 1,
        };
        save_index(&server.config.codex_home, std::slice::from_ref(&record)).unwrap();
        let shared = crate::relay::Shared::for_tab(1);
        let (upstream, _incoming) = tokio::sync::mpsc::unbounded_channel();
        let send = |method: &str, params: Value| {
            crate::relay::handle_notification_repo_limits(&server, &shared, method, Some(&params), &upstream);
        };
        let usage = |thread: &str, turn: &str, total: u64, last: u64| {
            send("thread/tokenUsage/updated", json!({
                "threadId": thread, "turnId": turn,
                "tokenUsage": { "total": { "totalTokens": total }, "last": { "totalTokens": last } }
            }));
        };
        usage("fork-replayed", "old-turn", 9_800, 700);
        assert_eq!(server.chat_repos.budget_snapshot(&record, 10_000).0, 0);
        for (thread, previous, used) in [
            ("fresh", 0, 200),
            ("fork", 9_800, 400),
            ("fork-replayed", 9_800, 600),
        ] {
            send("turn/started", json!({ "threadId": thread, "turn": { "id": "live" } }));
            usage(thread, "live", previous + 200, 200);
            usage(thread, "live", previous + 200, 200);
            assert_eq!(server.chat_repos.budget_snapshot(&record, 10_000).0, used, "{thread}");
        }
    }

    #[tokio::test]
    async fn full_access_typed_confirmation_grant_refusals_and_workspace_reset() {
        let s = scratch("full-access-route");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let bare_ro = make_bare_repo(&s.dir, "org/readonly");
        let (forge_url, _forge_handle) = start_fake_forge(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": true,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            },
            {
                "full_name": "org/readonly",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": true,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": false, "admin": false },
                "clone_url": format!("file://{}", bare_ro.display()),
            }
        ]))
        .await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        let cookie = owner_cookie(&server).await;

        let (_, open, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "signal", "chat": "c1" }),
        )
        .await;
        let thread = open["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());
        server
            .chat_repos
            .record_app_thread_async(&server.config.codex_home, &wt, "app-t1")
            .await
            .unwrap();

        let (_, open_ro, _) = post_json(
            &server,
            &cookie,
            "/api/repos/open",
            json!({ "repo": "org/readonly", "bridge": "signal", "chat": "c2" }),
        )
        .await;
        let thread_ro = open_ro["thread"].as_str().unwrap().to_string();

        // Initial state shows full_access_allowed = false and full_access = false.
        let (st, state_initial, body) = get_json(
            &server,
            &cookie,
            &format!("/api/repos/state?thread={thread}"),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(state_initial["full_access_allowed"], false);
        assert_eq!(state_initial["full_access"], false);
        assert!(!server.chat_repos.is_full_access_granted(&thread));

        // 1. Refused while full_access is off in settings (and nonce is unconsumed).
        let nonce = get_nonce(&server, &cookie, &thread, "access").await;
        let (st, res, _) = post_json(
            &server,
            &cookie,
            "/api/repos/access",
            json!({
                "thread": thread,
                "level": "full",
                "typed": "FULL ACCESS org/widget",
                "confirm": nonce,
            }),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert_eq!(
            res["error"],
            "Full Access is off for phone threads; turn it on at the node with `ragon chat repos full-access on`"
        );

        // Enable full_access in settings.
        std::fs::write(
            server.config.user_config.as_ref().unwrap(),
            "[chat_repos]\nfull_access = true\n",
        )
        .unwrap();

        // 2. Refused on a read-only checkout.
        let ro_nonce = get_nonce(&server, &cookie, &thread_ro, "access").await;
        let (st, res, _) = post_json(
            &server,
            &cookie,
            "/api/repos/access",
            json!({
                "thread": thread_ro,
                "level": "full",
                "typed": "FULL ACCESS org/readonly",
                "confirm": ro_nonce,
            }),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert_eq!(res["error"], "this repository is read-only on the forge");

        // 3. Refused when the air gap is on for this thread (via dreamference.toml in checkout folder).
        let wt_cfg = wt.join("dreamference.toml");
        std::fs::write(&wt_cfg, "ragon_airgapped = \"on\"\n").unwrap();
        let (st, res, _) = post_json(
            &server,
            &cookie,
            "/api/repos/access",
            json!({
                "thread": thread,
                "level": "full",
                "typed": "FULL ACCESS org/widget",
                "confirm": nonce,
            }),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert_eq!(
            res["error"],
            "Full Access runs commands with no sandbox, and the sandbox is what takes their network away, so the two are incompatible"
        );
        std::fs::remove_file(&wt_cfg).unwrap();

        // 4. Refused with missing or wrong `typed`, and `nonce` is still unconsumed afterwards.
        let (st, res, _) = post_json(
            &server,
            &cookie,
            "/api/repos/access",
            json!({
                "thread": thread,
                "level": "full",
                "confirm": nonce,
            }),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert_eq!(res["error"], "type FULL ACCESS org/widget exactly");

        let (st, res, _) = post_json(
            &server,
            &cookie,
            "/api/repos/access",
            json!({
                "thread": thread,
                "level": "full",
                "typed": "full access org/widget",
                "confirm": nonce,
            }),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert_eq!(res["error"], "type FULL ACCESS org/widget exactly");

        // Invalid level is refused with 400 and preserves the nonce.
        let (st, _, _) = post_json(
            &server,
            &cookie,
            "/api/repos/access",
            json!({
                "thread": thread,
                "level": "other",
                "confirm": nonce,
            }),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // 5. Granted with the exact text using the SAME unconsumed nonce, and shown in /state.
        let log = s.dir.join("public-audit");
        let router = crate::public_log::logged(server::router(server.clone()), log.clone(), None, Default::default());
        let request = Request::post("/api/repos/access")
            .header(header::HOST, HOST).header(header::ORIGIN, ORIGIN).header(header::COOKIE, &cookie)
            .body(Body::from(json!({
                "thread": thread, "level": "full", "typed": "FULL ACCESS org/widget", "confirm": nonce,
            }).to_string())).unwrap();
        let response = router.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["level"], "full");
        let file = std::fs::read_dir(log).unwrap().next().unwrap().unwrap().path();
        let entry: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        assert_eq!(entry["route"], "/api/repos/access");
        assert_eq!(entry["status"], 200);
        assert_eq!(entry["action"], "full-access");
        assert!(server.chat_repos.is_full_access_granted(&thread));

        let (st, state_granted, body) = get_json(
            &server,
            &cookie,
            &format!("/api/repos/state?thread={thread}"),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(state_granted["full_access_allowed"], true);
        assert_eq!(state_granted["full_access"], true);

        // 6. A used nonce is refused on replay with 409.
        let (st, res, _) = post_json(
            &server,
            &cookie,
            "/api/repos/access",
            json!({
                "thread": thread,
                "level": "full",
                "typed": "FULL ACCESS org/widget",
                "confirm": nonce,
            }),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT);
        assert_eq!(res["error"], "confirmation missing or expired");

        // 7. A messenger bridge never changes Full Access, as a `bridge=1` session or a Signal
        // bridge device: no nonce for it, no grant and no revoke.
        let code = auth::issue_login_code(&server.config.state_dir).unwrap();
        let login = Request::builder()
            .uri(format!("/login?code={code}&bridge=1"))
            .header(header::HOST, HOST)
            .body(Body::empty())
            .unwrap();
        let response = server::router(server.clone()).oneshot(login).await.unwrap();
        let bridge_cookie = response.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
        let (_, signal_token) = auth::add_device(&server.config.state_dir, "signal-bridge").unwrap();
        let signal_cookie = format!("{}={signal_token}", auth::DEVICE_COOKIE);
        for bridge in [&bridge_cookie, &signal_cookie] {
            let (st, res, _) = get_json(&server, bridge, &format!("/api/repos/state?thread={thread}&intent=access")).await;
            assert_eq!(st, StatusCode::FORBIDDEN, "{res}");
            assert!(res.get("confirm").is_none());
            for level in ["full", "workspace"] {
                let (st, res, _) = post_json(
                    &server,
                    bridge,
                    "/api/repos/access",
                    json!({ "thread": thread, "level": level, "typed": "FULL ACCESS org/widget", "confirm": nonce }),
                )
                .await;
                assert_eq!(st, StatusCode::FORBIDDEN, "{level}: {res}");
                assert_eq!(res["error"], "Full Access is changed only in the page, never through a messenger bridge");
            }
        }
        assert!(server.chat_repos.is_full_access_granted(&thread));

        // 8. `workspace` removes the grant with no nonce: ending it must work with the forge down.
        let (st, res, body) = post_json(
            &server,
            &cookie,
            "/api/repos/access",
            json!({
                "thread": thread,
                "level": "workspace",
            }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(res["level"], "workspace");
        assert!(!server.chat_repos.is_full_access_granted(&thread));

        let (st, state_after, body) = get_json(
            &server,
            &cookie,
            &format!("/api/repos/state?thread={thread}"),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(state_after["full_access"], false);

        // 9. The node's setting turned off drops the grant; turned on again, it stays dropped.
        let nonce = get_nonce(&server, &cookie, &thread, "access").await;
        let (st, _, body) = post_json(
            &server,
            &cookie,
            "/api/repos/access",
            json!({ "thread": thread, "level": "full", "typed": "FULL ACCESS org/widget", "confirm": nonce }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let user_config = server.config.user_config.clone().unwrap();
        std::fs::write(&user_config, "[chat_repos]\nfull_access = false\n").unwrap();
        let (_, state_off, _) = get_json(&server, &cookie, &format!("/api/repos/state?thread={thread}")).await;
        assert_eq!(state_off["full_access"], false);
        std::fs::write(&user_config, "[chat_repos]\nfull_access = true\n").unwrap();
        let (_, state_on, _) = get_json(&server, &cookie, &format!("/api/repos/state?thread={thread}")).await;
        assert_eq!(state_on["full_access"], false, "an old grant does not come back");
    }

    async fn bridge_session_cookie(server: &Arc<Server>) -> String {
        let code = auth::issue_login_code(&server.config.state_dir).unwrap();
        let login = Request::builder()
            .uri(format!("/login?code={code}&bridge=1"))
            .header(header::HOST, HOST)
            .body(Body::empty())
            .unwrap();
        let response = server::router(server.clone()).oneshot(login).await.unwrap();
        response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string()
    }

    /// An accounts service that attests `sk-ragon-bk1` as the phone bridge's binding key of user 7
    /// and refuses every other token.
    async fn binding_key_accounts() -> String {
        use tokio::io::AsyncReadExt;
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { return };
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 4096];
                    while !String::from_utf8_lossy(&raw).contains("\r\n\r\n") {
                        let n = stream.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&buf[..n]);
                    }
                    let text = String::from_utf8_lossy(&raw).into_owned();
                    let (status, answer) = if text.starts_with("GET /ragon/v1/users/me") && text.contains("Authorization: Bearer sk-ragon-bk1") {
                        (200, json!({ "username": "ann", "user_id": "7", "role": "admin", "key_name": "bridge-0123456789abcdef", "binding_verified": true }))
                    } else {
                        (401, json!({ "error": "invalid_token" }))
                    };
                    let payload = answer.to_string();
                    let reply = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}", payload.len());
                    let _ = stream.write_all(reply.as_bytes()).await;
                });
            }
        });
        addr
    }

    /// What a phone's `/push` and `/merge` send on an accounts node (audit row 24): the chat
    /// bridge's binding key as a Bearer, no cookie. `current`, `state`, `push` and `merge` must work for
    /// it end to end: the confirmed commit lands in the bare repository and the forge is told to merge it.
    #[tokio::test]
    async fn a_binding_key_pushes_and_merges_a_chats_checkout_on_an_accounts_node() {
        let s = scratch("binding-push-merge");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, forge, _forge_task) = start_fake_forge_with_state(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "private": true,
                "archived": false,
                "mirror": false,
                "updated_at": "2015-10-20T12:00:00Z",
                "permissions": { "push": true },
                "clone_url": format!("file://{}", bare.display())
            }
        ]))
        .await;
        let (server, _probe) = test_server_with_accounts(&s.dir, Some(forge_url), true, binding_key_accounts().await);
        std::fs::write(s.dir.join("user/.gitconfig"), "[user]\n\tname = owner\n\temail = owner@127.0.0.1\n").unwrap();
        let owner = owner_cookie(&server).await;
        let (_, open, _) = post_json(&server, &owner, "/api/repos/open", json!({ "repo": "org/widget", "bridge": "telegram", "chat": "chat42" })).await;
        let thread = open["thread"].as_str().unwrap().to_string();
        let wt = PathBuf::from(open["cwd"].as_str().unwrap());
        let branch = format!("phone/{thread}");
        let remote_ref = format!("refs/heads/{branch}");
        let commit = |text: &'static str| {
            let server = server.clone();
            let owner = owner.clone();
            let thread = thread.clone();
            let wt = wt.clone();
            async move {
                std::fs::write(wt.join("feature.txt"), text).unwrap();
                let nonce = get_nonce(&server, &owner, &thread, "commit").await;
                let (st, _, body) = post_json(&server, &owner, "/api/repos/commit", json!({ "thread": thread, "message": "change", "confirm": nonce })).await;
                assert_eq!(st, StatusCode::OK, "{body}");
            }
        };
        commit("one\n").await;
        let pr_nonce = get_nonce(&server, &owner, &thread, "pr").await;
        let (st, _, body) = post_json(&server, &owner, "/api/repos/pr", json!({ "thread": thread, "confirm": pr_nonce })).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        commit("two\n").await;
        let head = git_stdout(&wt, &["rev-parse", "HEAD"]).trim().to_string();
        assert_ne!(git_stdout(&bare, &["rev-parse", &remote_ref]).trim(), head, "the second commit is not pushed yet");

        // A Signal bridge's device cookie is a credential the guard still admits on `/api/repos/`: with
        // control scope it is let through (the control); watch-scoped it is refused at the handler, with
        // or without a client-made marker header.
        let (_, bridge_token) = auth::add_device_of(&server.config.state_dir, "signal-bridge", auth::DeviceKind::Bridge).unwrap();
        let device_state = |marker: bool| {
            let mut builder = Request::builder()
                .method("GET")
                .uri(format!("/api/repos/state?thread={thread}&intent=push"))
                .header(header::HOST, HOST)
                .header(header::COOKIE, format!("{}={bridge_token}", auth::DEVICE_COOKIE));
            if marker {
                builder = builder.header("x-ragon-binding-caller", "guess");
            }
            builder.body(Body::empty()).unwrap()
        };
        let (st, body) = call(&server, device_state(false)).await;
        assert_eq!(st, StatusCode::OK, "control-scoped bridge device: {body}");
        auth::set_scope(&server.config.state_dir, "signal-bridge", auth::Scope::Watch).unwrap();
        for marker in [false, true] {
            let (st, body) = call(&server, device_state(marker)).await;
            assert_eq!(st, StatusCode::FORBIDDEN, "watch device, marker {marker}: {body}");
            assert!(body.contains("watch scope only"), "{body}");
        }

        // From here the node has an account, and the bridge speaks only as its binding key.
        std::fs::write(server.config.state_dir.join("served-account.json"), r#"{"user_id": "7", "username": "ann"}"#).unwrap();
        let bearer = |method: &str, uri: &str, key: &str, body: Option<Value>| {
            let mut builder = Request::builder()
                .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 0))))
                .method(method)
                .uri(uri)
                .header(header::HOST, HOST)
                .header(header::AUTHORIZATION, format!("Bearer {key}"));
            if method != "GET" {
                builder = builder.header(header::ORIGIN, ORIGIN).header(header::CONTENT_TYPE, "application/json");
            }
            builder.body(body.map_or_else(Body::empty, |b| Body::from(b.to_string()))).unwrap()
        };
        let key = "sk-ragon-bk1";
        let send = |method: &'static str, uri: String, body: Option<Value>| {
            let server = server.clone();
            async move {
                let (st, text) = call(&server, bearer(method, &uri, key, body)).await;
                (st, serde_json::from_str::<Value>(&text).unwrap_or(Value::Null), text)
            }
        };
        let (st, _, _) = call_status(&server, bearer("GET", "/api/repos/current?bridge=telegram&chat=chat42", "sk-ragon-own", None)).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "a key that is no binding is refused");

        let (st, current, body) = send("GET", "/api/repos/current?bridge=telegram&chat=chat42&repo=org/widget".into(), None).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(current["checkout"]["thread"], json!(thread), "{body}");
        assert_eq!(current["checkout"]["branch"], json!(branch), "{body}");
        assert_eq!(current["checkout"]["base"], "main", "{body}");
        assert_eq!(current["checkout"]["repo"], "org/widget", "{body}");

        let (st, state, body) = send("GET", format!("/api/repos/state?thread={thread}&intent=push"), None).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert!(state["confirm"].as_str().is_some_and(|c| c.len() == 32 && c.bytes().all(|b| b.is_ascii_hexdigit())), "{body}");
        assert_eq!(state["unpushed"], 1, "{body}");
        assert_eq!(state["head"], json!(head), "{body}");
        let (st, pushed, body) = send("POST", "/api/repos/push".into(), Some(json!({ "thread": thread, "confirm": state["confirm"] }))).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(pushed["pushed"], 1, "{body}");
        assert_eq!(git_stdout(&bare, &["rev-parse", &remote_ref]).trim(), head, "the bare repository holds the pushed commit");

        // Bug #3131: the key is a phone bridge's, so it is given no nonce for Full Access.
        let (st, _, body) = send("GET", format!("/api/repos/state?thread={thread}&intent=access"), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{body}");

        forge.set_status(&head, "success", 1);
        forge.set_mergeable(1, true);
        let (st, state, body) = send("GET", format!("/api/repos/state?thread={thread}&intent=merge"), None).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert!(state["ahead"].as_u64().is_some_and(|n| n > 0), "{body}");
        let (st, merged, body) = send("POST", "/api/repos/merge".into(), Some(json!({ "thread": thread, "confirm": state["confirm"] }))).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(merged["merged"], true, "{body}");
        assert_eq!(merged["branch"], json!(branch), "{body}");
        assert_eq!(merged["into"], "main", "{body}");
        assert!(
            forge.requests.lock().unwrap().iter().any(|(method, path, body)| {
                method == "POST" && path == "/api/v1/repos/org/widget/pulls/1/merge" && body["head_commit_id"] == json!(head)
            }),
            "the forge was not told to merge the pushed commit"
        );

        // The routes a binding key does not open stay closed, with a real checkout behind them.
        let (st, _, _) = send("POST", "/api/repos/commit".into(), Some(json!({ "thread": thread, "message": "x", "confirm": "0" }))).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }

    async fn call_status(server: &Arc<Server>, req: Request<Body>) -> (StatusCode, Value, String) {
        let (st, text) = call(server, req).await;
        (st, serde_json::from_str(&text).unwrap_or(Value::Null), text)
    }

    #[tokio::test]
    async fn g14_drain_route_auth_and_signal_matrix_exclusion() {
        let s = scratch("g14-drain-auth");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let repos_json = json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "updated_at": "2015-10-20T10:00:00Z",
                "private": false,
                "archived": false,
                "mirror": false,
                "permissions": { "pull": true, "push": true, "admin": true },
                "clone_url": format!("file://{}", bare.display()),
            }
        ]);
        let (forge_url, _forge_handle) = start_fake_forge(repos_json).await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);

        let owner = owner_cookie(&server).await;
        let bridge = bridge_session_cookie(&server).await;
        let (_, dev_tok) = auth::add_device(&server.config.state_dir, "laptop").unwrap();
        let device = format!("{}={dev_tok}", auth::DEVICE_COOKIE);

        // No cookie -> 401
        let req_no_cookie = Request::builder()
            .uri("/api/repos/notices?after=0")
            .header(header::HOST, HOST)
            .body(Body::empty())
            .unwrap();
        let resp_no_cookie = server::router(server.clone()).oneshot(req_no_cookie).await.unwrap();
        assert_eq!(resp_no_cookie.status(), StatusCode::UNAUTHORIZED);

        // Owner session (not bridge=1) -> 403
        let (st_owner, _, _) = get_json(&server, &owner, "/api/repos/notices?after=0").await;
        assert_eq!(st_owner, StatusCode::FORBIDDEN);
        let (st_curr_owner, _, _) =
            get_json(&server, &owner, "/api/repos/current?bridge=telegram&chat=123").await;
        assert_eq!(st_curr_owner, StatusCode::FORBIDDEN);

        // A paired browser device opens nothing -> 401
        let (st_dev, _, _) = get_json(&server, &device, "/api/repos/notices?after=0").await;
        assert_eq!(st_dev, StatusCode::UNAUTHORIZED);

        // Record events across signal, matrix, telegram, discord
        server.chat_repos.record_event(
            "signal:s1",
            "org/widget",
            Some("3f2a9c1e"),
            None,
            RepoEventKind::TurnStopped,
        );
        server.chat_repos.record_event(
            "matrix:m1",
            "org/widget",
            Some("3f2a9c1e"),
            None,
            RepoEventKind::TurnStopped,
        );
        server.chat_repos.record_event(
            "telegram:123",
            "org/widget",
            Some("3f2a9c1e"),
            None,
            RepoEventKind::TurnFinished { files: 2 },
        );
        server.chat_repos.record_event(
            "discord:456",
            "org/widget",
            Some("3f2a9c1e"),
            None,
            RepoEventKind::ApprovalWaiting,
        );

        // Bridge session drains only telegram and discord
        let (st_bridge, drained, _) = get_json(&server, &bridge, "/api/repos/notices?after=0").await;
        assert_eq!(st_bridge, StatusCode::OK);
        let notices = drained["notices"].as_array().unwrap();
        assert_eq!(notices.len(), 2);
        assert_eq!(notices[0]["chat_key"], "telegram:123");
        assert_eq!(notices[0]["kind"], "turn_finished");
        assert_eq!(notices[0]["files"], 2);
        assert_eq!(notices[1]["chat_key"], "discord:456");
        assert_eq!(notices[1]["kind"], "approval_waiting");
        let last_seq = drained["seq"].as_u64().unwrap();
        assert_eq!(last_seq, 4);

        // Polling after=last_seq returns empty
        let (_, drained2, _) =
            get_json(&server, &bridge, &format!("/api/repos/notices?after={last_seq}")).await;
        assert_eq!(drained2["notices"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn g14_recording_points_deduplicated_across_two_tabs_and_bridge_turn_refusal() {
        let s = scratch("g14-dedup-and-events");
        let bare = make_bare_repo(&s.dir, "org/widget");
        let (forge_url, _forge_state, _forge_handle) = start_fake_forge_with_state(json!([
            {
                "full_name": "org/widget",
                "default_branch": "main",
                "private": false,
                "archived": false,
                "mirror": false,
                "updated_at": "2015-10-20T12:00:00Z",
                "permissions": { "push": true },
                "clone_url": format!("file://{}", bare.display())
            }
        ]))
        .await;
        let (server, probe) = test_server(&s.dir, Some(forge_url), true);
        std::fs::write(
            s.dir.join("user/.gitconfig"),
            "[user]\n\tname = owner\n\temail = owner@127.0.0.1\n",
        )
        .unwrap();
        let owner = owner_cookie(&server).await;
        let bridge = bridge_session_cookie(&server).await;

        // 1. Open repo for telegram:chat42 -> records Switched and sets current_repo
        let (st, opened, _) = post_json(
            &server,
            &owner,
            "/api/repos/open",
            json!({ "repo": "org/widget", "bridge": "telegram", "chat": "chat42" }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let thread = opened["thread"].as_str().unwrap().to_string();
        let wt_dir = PathBuf::from(opened["cwd"].as_str().unwrap());
        let app_thread = "0195f0a0-0042";
        server
            .chat_repos
            .record_app_thread(&server.config.codex_home, &wt_dir, app_thread)
            .unwrap();

        let (st_curr, curr, _) =
            get_json(&server, &bridge, "/api/repos/current?bridge=telegram&chat=chat42").await;
        assert_eq!(st_curr, StatusCode::OK);
        assert_eq!(curr["repo"], "org/widget");
        assert!(
            curr["topic_repo_names"]
                .as_array()
                .unwrap()
                .contains(&json!("org/widget"))
        );

        // 2. Defense in depth: bridge=1 session cannot put input into a Telegram checkout's thread
        for method in [
            "turn/start",
            "turn/steer",
            "thread/queue/add",
            "thread/queue/update",
            "thread/queue/start",
            "thread/goal/set",
            "thread/shellCommand",
            "review/start",
        ] {
            let msg = json!({
                "id": 1,
                "method": method,
                "params": { "threadId": app_thread }
            });
            let res = crate::relay::check_bridge_repo_turn(&server, true, &msg);
            assert!(res.is_err(), "{method} from bridge=1 on telegram repo must be refused");
            let res_owner = crate::relay::check_bridge_repo_turn(&server, false, &msg);
            assert!(res_owner.is_ok(), "{method} from owner tab must be allowed");
        }
        let read = json!({ "id": 2, "method": "thread/read", "params": { "threadId": app_thread } });
        assert!(crate::relay::check_bridge_repo_turn(&server, true, &read).is_ok(), "reading is not input");

        // 3. ApprovalWaiting deduplicated across two tabs, and ApprovalDeclineSoon after 9 minutes
        let tab1 = Arc::new(crate::relay::Shared::for_tab(101));
        let tab2 = Arc::new(crate::relay::Shared::for_tab(102));
        let (out1, _rx1) = tokio::sync::mpsc::unbounded_channel();
        let (out2, _rx2) = tokio::sync::mpsc::unbounded_channel();
        let (up1, _urx1) = tokio::sync::mpsc::unbounded_channel();
        let (up2, _urx2) = tokio::sync::mpsc::unbounded_channel();

        probe.set_now_ms(1_000_000);
        let approval_req = json!({
            "id": 77,
            "method": "item/commandExecution/requestApproval",
            "params": {
                "threadId": app_thread,
                "turnId": "turn-1",
                "itemId": "cmd-1",
                "command": "cargo test"
            }
        })
        .to_string();
        crate::relay::deliver(&server, &tab1, &out1, 101, &approval_req, &up1);
        crate::relay::deliver(&server, &tab2, &out2, 102, &approval_req, &up2);

        // Advance clock by 9 minutes -> ApprovalDeclineSoon recorded once
        probe.set_now_ms(1_000_000 + 9 * 60 * 1000);
        server.chat_repos.check_pending_approvals();
        server.chat_repos.check_pending_approvals();

        // 4. Write two dirty files in checkout and deliver turn/completed on both tabs -> TurnFinished { files: 2 } once
        std::fs::write(wt_dir.join("a.txt"), "hello\n").unwrap();
        std::fs::write(wt_dir.join("b.txt"), "world\n").unwrap();
        let turn_done = json!({
            "method": "turn/completed",
            "params": {
                "threadId": app_thread,
                "turn": { "id": "turn-1", "status": "completed" }
            }
        })
        .to_string();
        crate::relay::deliver(&server, &tab1, &out1, 101, &turn_done, &up1);
        crate::relay::deliver(&server, &tab2, &out2, 102, &turn_done, &up2);

        // 5. Commit, refused push (denylist), clean push, and merge
        std::fs::write(
            s.dir.join("user/.config/dreamference/anonymity-denylist.txt"),
            "SECRET_DENY_TOKEN\n",
        )
        .unwrap();
        std::fs::write(wt_dir.join("a.txt"), "contains SECRET_DENY_TOKEN\n").unwrap();
        let nonce_c1 = get_nonce(&server, &owner, &thread, "commit").await;
        let (st_c1, _, _) = post_json(
            &server,
            &owner,
            "/api/repos/commit",
            json!({ "thread": thread, "message": "first", "confirm": nonce_c1 }),
        )
        .await;
        assert_eq!(st_c1, StatusCode::OK);

        let nonce_p1 = get_nonce(&server, &owner, &thread, "push").await;
        let (st_p1, _, _) = post_json(
            &server,
            &owner,
            "/api/repos/push",
            json!({ "thread": thread, "confirm": nonce_p1 }),
        )
        .await;
        assert_eq!(st_p1, StatusCode::UNPROCESSABLE_ENTITY);

        // Remove denylist and push + merge
        std::fs::remove_file(s.dir.join("user/.config/dreamference/anonymity-denylist.txt")).unwrap();
        let nonce_p2 = get_nonce(&server, &owner, &thread, "push").await;
        let (st_p2, _, _) = post_json(
            &server,
            &owner,
            "/api/repos/push",
            json!({ "thread": thread, "confirm": nonce_p2 }),
        )
        .await;
        assert_eq!(st_p2, StatusCode::OK);

        let nonce_m = get_nonce(&server, &owner, &thread, "merge").await;
        let (st_m, _, _) = post_json(
            &server,
            &owner,
            "/api/repos/merge",
            json!({ "thread": thread, "confirm": nonce_m }),
        )
        .await;
        assert_eq!(st_m, StatusCode::OK);

        // 6. /api/repos/off -> clears current_repo and records RepoOff { uncommitted: 1 } (b.txt was committed with a.txt, add 1 dirty file first)
        std::fs::write(wt_dir.join("dirty.txt"), "uncommitted\n").unwrap();
        let (st_off, off_res, _) = post_json(
            &server,
            &owner,
            "/api/repos/off",
            json!({ "bridge": "telegram", "chat": "chat42" }),
        )
        .await;
        assert_eq!(st_off, StatusCode::OK);
        assert_eq!(off_res["uncommitted"], 1);
        let (_, curr_after, _) =
            get_json(&server, &bridge, "/api/repos/current?bridge=telegram&chat=chat42").await;
        assert!(curr_after["repo"].is_null());

        let (_, drained, _) = get_json(&server, &bridge, "/api/repos/notices?after=0").await;
        let kinds: Vec<&str> = drained["notices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["kind"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            vec![
                "switched",
                "approval_waiting",
                "approval_decline_soon",
                "turn_finished",
                "refused",
                "pushed",
                "merged",
                "repo_off"
            ]
        );
        let finished_notice = &drained["notices"].as_array().unwrap()[3];
        assert_eq!(finished_notice["files"], 2);
    }

    #[tokio::test]
    async fn the_listing_is_cached_for_a_minute_then_fetched_again() {
        let s = scratch("listing-cache");
        let (forge_url, forge, _forge_task) = start_fake_forge_with_state(json!([
            {
                "full_name": "org/widget",
                "default_branch": "trunk",
                "private": true,
                "archived": false,
                "mirror": true,
                "updated_at": "2015-10-20T12:00:00Z",
                "permissions": { "push": true }
            }
        ]))
        .await;
        let (server, _probe) = test_server(&s.dir, Some(forge_url), true);
        let cookie = owner_cookie(&server).await;
        let list = || {
            Request::builder()
                .method("GET")
                .uri("/api/repos")
                .header(header::HOST, HOST)
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap()
        };
        let searches = || {
            forge.requests.lock().unwrap().iter().filter(|(_, path, _)| path.starts_with("/api/v1/repos/search")).count()
        };

        // §4.3: the first listing asks the forge; the fields the page shows come from its answer.
        let (status, body) = call(&server, list()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let listed: Value = serde_json::from_str(&body).unwrap();
        let entry = &listed.as_array().unwrap()[0];
        assert_eq!(entry["repo"], "org/widget");
        assert_eq!(entry["default_branch"], "trunk");
        assert_eq!(entry["pushed_at"], "2015-10-20T12:00:00Z");
        assert_eq!((entry["private"].clone(), entry["archived"].clone(), entry["mirror"].clone()), (json!(true), json!(false), json!(true)));
        let first = searches();
        assert!(first >= 1);

        // Within the minute the same listing is served from the cache.
        let (status, again) = call(&server, list()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(again, body);
        assert_eq!(searches(), first);

        // Past the minute the forge is asked again.
        {
            let mut cached = server.chat_repos.listing.lock().await;
            let entry = cached.as_mut().unwrap();
            entry.at = Instant::now().checked_sub(LISTING_TTL + Duration::from_secs(1)).unwrap();
        }
        let (status, _) = call(&server, list()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(searches(), 2 * first);
    }
}

#[cfg(test)]
mod radix_plus_tests {
    use super::*;

    #[test]
    fn a_forge_response_with_a_signed_number_is_refused() {
        assert_eq!(parse_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nx").unwrap().0, 200);
        assert!(parse_http_response(b"HTTP/1.1 +200 OK\r\nContent-Length: 1\r\n\r\nx").is_err());
        assert!(parse_http_response("HTTP/1.1 \u{662}00 OK\r\nContent-Length: 1\r\n\r\nx".as_bytes()).is_err());
        assert_eq!(decode_chunked(b"1\r\nx\r\n0\r\n\r\n").unwrap(), b"x");
        assert!(decode_chunked(b"+1\r\nx\r\n0\r\n\r\n").is_err());
        assert!(decode_chunked("\u{661}\r\nx\r\n0\r\n\r\n".as_bytes()).is_err());
    }
}
