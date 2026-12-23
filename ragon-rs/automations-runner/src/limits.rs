//! Process limits of a run (§4.4 step 3, §4.9).
//!
//! Linux: the app-server starts inside `systemd-run --user --scope` with Night Shift's memory and
//! CPU values plus node jobs' task limit. Mac and Windows take the node specs' limits once built.

use std::ffi::OsString;
use std::time::Duration;

use ragon_automations::{DEFAULT_MAX_MINUTES, MAX_MAX_MINUTES, MIN_MAX_MINUTES};

/// `MemoryMax` when `[automations] task_memory` is not set.
pub const DEFAULT_TASK_MEMORY: &str = "8G";
/// Seconds the scope outlives the runner's own deadline, so the runner records `timed_out` first.
pub const SCOPE_GRACE_SECS: u64 = 120;
/// How long a run may wait for the model beyond its minutes: the longest stay of a background
/// request in the primary's queue (`PlacementLimits.background_wait_s`).
pub const SEAT_WAIT: Duration = Duration::from_secs(30 * 60);

/// The limits of one run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// `MemoryMax` of the scope, such as `8G`.
    pub memory_max: String,
    /// Minutes the run may work, 1 to 90.
    pub max_minutes: u32,
}

impl Limits {
    /// Builds the limits, clamping the minutes to 1..=90 and refusing a malformed memory value.
    ///
    /// Args:
    ///     max_minutes: The sidecar's `max_minutes` (default 30).
    ///     task_memory: `[automations] task_memory`, digits with an optional K, M, G or T.
    pub fn new(max_minutes: Option<u32>, task_memory: Option<&str>) -> Limits {
        let minutes = max_minutes
            .unwrap_or(DEFAULT_MAX_MINUTES)
            .clamp(MIN_MAX_MINUTES, MAX_MAX_MINUTES);
        let memory = task_memory
            .map(str::trim)
            .filter(|m| valid_memory(m))
            .unwrap_or(DEFAULT_TASK_MEMORY);
        Limits {
            memory_max: memory.to_owned(),
            max_minutes: minutes,
        }
    }

    /// How long the run may work, by the runner's own clock.
    pub fn deadline(&self) -> Duration {
        Duration::from_secs(u64::from(self.max_minutes) * 60)
    }

    /// `systemd-run` arguments up to and including the `--` before the command; the scope is
    /// named `unit` so the runner can stop everything the run started.
    pub fn scope_prefix(&self, unit: &str) -> Vec<String> {
        let runtime = (self.deadline() + SEAT_WAIT).as_secs() + SCOPE_GRACE_SECS;
        let mut argv: Vec<String> = ["systemd-run", "--user", "--scope", "--quiet", "--collect"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        argv.push(format!("--unit={unit}"));
        for prop in [
            format!("MemoryMax={}", self.memory_max),
            "MemorySwapMax=0".to_owned(),
            "CPUQuota=400%".to_owned(),
            "TasksMax=4096".to_owned(),
            format!("RuntimeMaxSec={runtime}"),
        ] {
            argv.push("-p".to_owned());
            argv.push(prop);
        }
        argv.push("--".to_owned());
        argv
    }

    /// The scope prefix followed by `command`.
    pub fn wrap(&self, unit: &str, command: &[OsString]) -> Vec<OsString> {
        let mut argv: Vec<OsString> = self.scope_prefix(unit).into_iter().map(OsString::from).collect();
        argv.extend(command.iter().cloned());
        argv
    }
}

fn valid_memory(value: &str) -> bool {
    let digits = value.trim_end_matches(['K', 'M', 'G', 'T']);
    !digits.is_empty()
        && value.len() - digits.len() <= 1
        && digits.bytes().all(|b| b.is_ascii_digit())
        && digits.bytes().any(|b| b != b'0')
}

/// The scope unit of a run.
pub fn scope_unit(run_id: &str) -> String {
    format!("ragon-automation-{run_id}")
}
