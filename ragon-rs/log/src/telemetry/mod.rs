//! Local telemetry (specs/DREAMFERENCE_OBSERVABILITY.md O1, §2.1, §3): one store per user and node (the
//! crate `telemetry-store`) keeps what the [`Producer`]s of the product's processes send it over private OS
//! IPC. Off unless `[features] telemetry = true`: then nothing is created, no thread, socket or file.
//!
//! Nothing here blocks a turn. A producer's queue is bounded in bytes and in records; a record
//! that does not fit, or has no store to go to, is dropped and counted by reason.
//!
//! There is no network here and no exporter (O-E). The records are typed, so no text of a user can
//! be put in one, and the store keeps its own rendering of what it accepted, never the bytes it was sent.

mod context;
mod counters;
pub mod instrument;
mod ipc;
pub mod otlp;
mod producer;
mod record;
mod turns;
pub mod view;

pub use context::{TraceContext, is_producer_id};
pub use counters::{COUNTERS_FILE, load_counters};
pub use producer::Producer;
pub use record::{ErrorKind, OPERATIONS, Operation, Outcome, Record, Severity, components};
pub use turns::{Channel, TurnTraces};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

/// One framed record: a 4-byte big-endian length and the JSON (provisional, §3 Storage budgets).
pub const RECORD_MAX_BYTES: usize = 4 * 1024;
/// Everything queued on the node, over all producers (provisional, §3 Storage budgets).
pub const NODE_QUEUE_MAX_BYTES: usize = 8 * 1024 * 1024;
/// Connections the store holds; with [`PRODUCER_QUEUE_MAX_BYTES`] this keeps the node's cap.
pub const CONNECTIONS_MAX: usize = 128;
/// One producer's share of the node's queue.
pub const PRODUCER_QUEUE_MAX_BYTES: usize = NODE_QUEUE_MAX_BYTES / CONNECTIONS_MAX;
/// One producer's queue in records.
pub const PRODUCER_QUEUE_MAX_RECORDS: usize = 256;

/// The longest line of a stored file, with its newline: the store closes a batch at 60 KiB.
pub const LINE_MAX_BYTES: u64 = 60 * 1024 + 1;

/// The storage limits (§3 Storage budgets).
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The diagnostics directory as a whole, this store included.
    pub diagnostics_bytes: u64,
    pub trace_bytes: u64,
    pub max_age: Duration,
    /// A segment is closed at this size, or when its first record is `segment_age` old.
    pub segment_bytes: u64,
    pub segment_age: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            diagnostics_bytes: 256 * 1024 * 1024,
            trace_bytes: 64 * 1024 * 1024,
            max_age: Duration::from_secs(14 * 86_400),
            segment_bytes: 4 * 1024 * 1024,
            segment_age: Duration::from_secs(86_400),
        }
    }
}

/// Records dropped, by reason. The keys are those of `dreamference/config/trace_storage_budget.py`
/// and the store's own: `unavailable`, `invalid_record`, `not_authorized`.
pub type Drops = BTreeMap<&'static str, u64>;

/// Why a record was dropped.
pub mod reason {
    pub const TOO_LARGE: &str = "record_too_large";
    pub const QUEUE_FULL: &str = "queue_full";
    pub const UNAVAILABLE: &str = "unavailable";
    pub const INVALID: &str = "invalid_record";
    pub const NOT_AUTHORIZED: &str = "not_authorized";
    pub const STORAGE_FULL: &str = "storage_full";
    pub const STORAGE_ERROR: &str = "storage_error";
    pub const EXPIRED: &str = "expired";
    pub const EVICTED: &str = "storage_evicted";

    /// Every reason a counter may carry.
    pub const ALL: [&str; 9] = [
        TOO_LARGE,
        QUEUE_FULL,
        UNAVAILABLE,
        INVALID,
        NOT_AUTHORIZED,
        STORAGE_FULL,
        STORAGE_ERROR,
        EXPIRED,
        EVICTED,
    ];
    /// The reasons a producer may report.
    pub const PRODUCER: [&str; 3] = [TOO_LARGE, QUEUE_FULL, UNAVAILABLE];
}

/// Whether a `config.toml` switches telemetry on. Only `[features] telemetry = true` does; a file
/// that does not parse, a missing key and a value of another type are off.
pub fn enabled(config: &str) -> bool {
    config
        .parse::<toml::Table>()
        .ok()
        .and_then(|table| table.get("features")?.get("telemetry")?.as_bool())
        .unwrap_or(false)
}

/// Whether the `config.toml` text also switches the export to the admin's own collector on. Off unless
/// `telemetry` is on; the collector itself is set by an admin action (ragon-rs/telemetry-export).
pub fn export_enabled(config: &str) -> bool {
    enabled(config)
        && config
            .parse::<toml::Table>()
            .ok()
            .and_then(|table| table.get("features")?.get("telemetry_export")?.as_bool())
            .unwrap_or(false)
}

/// Makes `dir` this account's own private directory, or says why it is not.
pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    ipc::private_dir(dir)
}

/// Whether nobody but this account, the system and the administrators gets at `path`, by the access
/// list Windows applies to it.
#[cfg(windows)]
pub fn only_this_account(path: &Path) -> std::io::Result<()> {
    ipc::only_this_account(path)
}

/// Whether nobody but this account, the system and the administrators can change `path`, its rules or
/// its owner, or delete it. Others may read it.
#[cfg(windows)]
pub fn only_this_account_writes(path: &Path) -> std::io::Result<()> {
    ipc::only_this_account_writes(path)
}

/// The name of a component's pipe for the store in `dir`.
#[cfg(windows)]
pub fn pipe_name(dir: &Path, component: &str) -> String {
    ipc::pipe(dir, component)
}

/// The SID of this account.
#[cfg(windows)]
pub fn own_sid() -> std::io::Result<String> {
    ipc::own_sid()
}

/// The SID of the account at the other end of a pipe's server end, from which something was read.
#[cfg(windows)]
pub fn pipe_client_sid(pipe: std::os::windows::io::BorrowedHandle<'_>) -> std::io::Result<String> {
    ipc::client_sid(pipe)
}

fn home() -> Option<PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

static CHOSEN_HOME: OnceLock<PathBuf> = OnceLock::new();

/// Names the folder of this process's `config.toml` where the environment does not: the Windows node's
/// service reads the node's, as Admin does. Once, at the start of the process.
pub fn use_home(codex_home: PathBuf) {
    let _ = CHOSEN_HOME.set(codex_home);
}

/// The folder named by [`use_home`].
pub fn chosen_home() -> Option<&'static Path> {
    CHOSEN_HOME.get().map(PathBuf::as_path)
}

/// The user's `config.toml`: under [`chosen_home`], else `$CODEX_HOME`, else `~/.ragon`.
pub fn default_config() -> Option<PathBuf> {
    chosen_home()
        .map(Path::to_path_buf)
        .or_else(|| {
            std::env::var_os("CODEX_HOME")
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| home().map(|home| home.join(".ragon")))
        .map(|dir| dir.join("config.toml"))
}

/// Where the writer keeps its endpoints and records: `telemetry` in the diagnostics directory
/// ([`crate::default_log_dir`]; `%LOCALAPPDATA%\dreamference\logs` on Windows). `None` without a home.
pub fn default_dir() -> Option<PathBuf> {
    dir_of(std::env::var_os("HOME").map(PathBuf::from))
}

/// Where the export of the account whose home folder is `home` keeps its state: `telemetry-export` beside
/// the writer's directory.
pub fn export_dir(home: &Path) -> Option<PathBuf> {
    Some(dir_of(Some(home.to_path_buf()))?.with_file_name("telemetry-export"))
}

/// In [`export_dir`]: the path of the policy file that Admin writes the air gap to, and nothing else. Admin
/// writes it at every change; the exporter reads that file beside its own ones, because its home folder may
/// be another one than Admin's. Nothing removes it.
pub const ADMIN_POLICY_FILE: &str = "admin-policy";

/// What [`ADMIN_POLICY_FILE`] holds for `policy`; `None` for a path that would not be found again by it.
pub fn admin_policy_name(policy: &Path) -> Option<&str> {
    policy.to_str().filter(|_| policy.is_absolute())
}

fn dir_of(home: Option<PathBuf>) -> Option<PathBuf> {
    let logs = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())?
            .join("dreamference")
            .join("logs")
    } else {
        Some(crate::writer::log_dir_of(home)).filter(|p| p.is_absolute())?
    };
    Some(logs.join("telemetry"))
}

/// [`enabled`] for a file; one that cannot be read is off.
pub fn enabled_in(config: &Path) -> bool {
    std::fs::read_to_string(config).is_ok_and(|text| enabled(&text))
}

/// [`export_enabled`] for a file; one that cannot be read is off.
pub fn export_enabled_in(config: &Path) -> bool {
    std::fs::read_to_string(config).is_ok_and(|text| export_enabled(&text))
}

/// A payload with its length in front, or `None` when it is over [`RECORD_MAX_BYTES`].
fn frame(payload: &[u8]) -> Option<Vec<u8>> {
    let framed = payload.len() + 4;
    if framed > RECORD_MAX_BYTES {
        return None;
    }
    let mut out = Vec::with_capacity(framed);
    out.extend((payload.len() as u32).to_be_bytes());
    out.extend(payload);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_boolean_true_switches_telemetry_on() {
        assert!(enabled("[features]\ntelemetry = true\n"));
        assert!(enabled("model = \"m\"\nfeatures.telemetry = true\n"));
        for off in [
            "",
            "[features]\n",
            "[features]\ntelemetry = false\n",
            "[features]\ntelemetry = \"true\"\n",
            "[features]\ntelemetry = 1\n",
            "telemetry = true\n",
            "[features]\ntelemetry = true\nbroken",
        ] {
            assert!(!enabled(off), "{off:?}");
        }
    }

    #[test]
    fn the_producers_together_keep_the_nodes_queue_cap() {
        assert_eq!(
            PRODUCER_QUEUE_MAX_BYTES * CONNECTIONS_MAX,
            NODE_QUEUE_MAX_BYTES
        );
        assert!(PRODUCER_QUEUE_MAX_BYTES >= RECORD_MAX_BYTES);
        assert_eq!(frame(&[0; RECORD_MAX_BYTES - 4]).unwrap().len(), 4096);
        assert!(frame(&[0; RECORD_MAX_BYTES - 3]).is_none());
    }
}
