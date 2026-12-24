//! What the watchdog reads in the same way on every system (tracker #197): the installation's
//! account, its disk, the web server's answer, the model server's counters and the state of an update.

use crate::child::{self, Answer};
use crate::repair::{Turn, Unit};
use crate::{Observation, RECOVERY_S, Readiness, RecoveryWindow, rollback};
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(unix)]
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const LOOK: Duration = Duration::from_secs(10);
/// Longer than the node monitor waits for systemd.
pub const RESTART: Duration = Duration::from_secs(60);
const SETTLE: Duration = Duration::from_secs(30);
const PROBE: Duration = Duration::from_secs(3);
/// A web server that takes connections and answers none for this long hangs. A slow start is over by
/// then, and one long pause is not a fault.
const HUNG: Duration = Duration::from_secs(60);
/// Requests waiting and no new token for this long, as the node monitor has it.
const WEDGED: Duration = Duration::from_secs(60);
/// The service manager's own tries come first: systemd refuses a start right after them.
const WAIT: Duration = Duration::from_secs(15);

#[cfg(any(not(target_os = "linux"), test))]
/// Longer than six of launchd's own tries, which come ten seconds apart, and than the three of
/// Windows.
const GIVEN_UP: Duration = Duration::from_secs(60);
#[cfg(any(not(target_os = "linux"), test))]
/// A service that failed is well again once one process of it has lived this long.
const STEADY: Duration = Duration::from_secs(30);

#[cfg(unix)]
pub const PROGRAMS: &str = ".local/share/dreamference/ragon/bin";
pub const WEB_PORT: u16 = 3100;
const ENGINE_PORT: u16 = 18000;
const METRICS_LIMIT: usize = 256 * 1024;

#[cfg(unix)]
pub const RESCUE: &str = "/usr/local/lib/ragon-generations/ragon-rescue";
#[cfg(target_os = "macos")]
const UPDATE_STATE: &str = "/Library/Application Support/Ragon Update";
#[cfg(all(unix, not(target_os = "macos")))]
const UPDATE_STATE: &str = "/var/lib/ragon-update";

const GIB: u64 = 1 << 30;

/// The installation's account, as its programs are run.
#[cfg(unix)]
pub struct Account {
    pub user: u32,
    #[cfg(target_os = "linux")]
    pub group: u32,
    #[cfg(target_os = "linux")]
    pub home: PathBuf,
}

#[cfg(unix)]
impl Account {
    /// Looked up each time. A home of the system account names no ordinary one to repair for.
    pub fn of(home: &Path) -> Option<Self> {
        if !rustix::process::geteuid().is_root() {
            return None;
        }
        let found = fs::symlink_metadata(home).ok()?;
        (found.is_dir() && found.uid() != 0).then(|| Self {
            user: found.uid(),
            #[cfg(target_os = "linux")]
            group: found.gid(),
            #[cfg(target_os = "linux")]
            home: home.to_owned(),
        })
    }
}

/// Nobody but root can change this file or folder.
#[cfg(unix)]
pub fn is_roots(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|found| found.uid() == 0 && found.mode() & 0o022 == 0)
}

/// Unix seconds.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Waits, for a bounded time, until this is so.
pub fn settled(mut passing: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + SETTLE;
    loop {
        if passing() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// The home's own volume: only there can the listed caches make room.
#[cfg(unix)]
pub fn disk(home: &Path) -> Readiness {
    match rustix::fs::statvfs(home) {
        Ok(disk) if disk.f_blocks > 0 => {
            let bytes = |blocks: u64| blocks.saturating_mul(disk.f_frsize);
            if is_full(bytes(disk.f_blocks), bytes(disk.f_bavail)) {
                Readiness::Failed
            } else {
                Readiness::Passing
            }
        }
        _ => Readiness::Unknown,
    }
}

/// Below the node monitor's 15 GiB, or below a twentieth of a volume that is small.
pub fn is_full(total: u64, free: u64) -> bool {
    free < (total / 20).min(15 * GIB)
}

/// The web server runs. Only one that takes connections and stays silent hangs: a port that is
/// closed, or not known, proves nothing.
#[derive(Default)]
pub struct Web {
    /// Since when it takes connections and answers none.
    silent: Option<Instant>,
}

impl Web {
    pub fn look(&mut self, port: Option<u16>) -> Unit {
        let answer = port.map(|port| child::get(port, "/healthz", 1, PROBE));
        self.note(answer.as_ref(), Instant::now())
    }

    fn note(&mut self, answer: Option<&Answer>, now: Instant) -> Unit {
        match answer {
            Some(Answer::Said(_)) => {
                self.silent = None;
                Unit::Passing
            }
            Some(Answer::Silent) => {
                if now.duration_since(*self.silent.get_or_insert(now)) >= HUNG {
                    Unit::Hung
                } else {
                    Unit::Starting
                }
            }
            Some(Answer::Closed) | None => {
                self.silent = None;
                Unit::Unknown
            }
        }
    }

    pub fn forget(&mut self) {
        self.silent = None;
    }
}

#[cfg(any(not(target_os = "linux"), test))]
/// How long a service has not stayed up.
#[derive(Default)]
pub struct Failing {
    since: Option<Instant>,
    /// The process that runs now, and since when.
    up: Option<(u32, Instant)>,
}

#[cfg(any(not(target_os = "linux"), test))]
impl Failing {
    pub fn note(&mut self, pid: Option<u32>, now: Instant) -> Unit {
        match (pid, self.since) {
            (Some(_), None) => Unit::Passing,
            (Some(pid), Some(_)) => {
                let (_, up) = *self
                    .up
                    .insert(self.up.filter(|(old, _)| *old == pid).unwrap_or((pid, now)));
                if now.duration_since(up) >= STEADY {
                    *self = Self::default();
                    return Unit::Passing;
                }
                Unit::Starting
            }
            (None, _) => {
                self.up = None;
                let since = *self.since.get_or_insert(now);
                if now.duration_since(since) >= GIVEN_UP {
                    Unit::Dead
                } else {
                    Unit::Starting
                }
            }
        }
    }
}

/// The one try that a system service gets for each incident; on Linux the account's services share
/// theirs (N3).
#[derive(Default)]
pub struct Tries {
    failed: Option<Instant>,
    passing: Option<Instant>,
    pub tried: bool,
}

impl Tries {
    pub fn note(&mut self, unit: Unit, now: Instant) {
        match unit {
            Unit::Dead | Unit::Hung => {
                self.failed.get_or_insert(now);
                self.passing = None;
            }
            Unit::Passing => {
                let since = *self.passing.get_or_insert(now);
                self.failed = None;
                if now.duration_since(since) >= Duration::from_secs(RECOVERY_S) {
                    self.tried = false;
                }
            }
            Unit::Off => *self = Self::default(),
            _ => self.passing = None,
        }
    }

    pub fn turn(&self, now: Instant) -> Turn {
        match self.failed {
            _ if self.tried => Turn::Spent,
            Some(since) if now.duration_since(since) >= WAIT => Turn::Free,
            _ => Turn::Later,
        }
    }
}

#[derive(Default)]
pub struct Model {
    tokens: Option<f64>,
    progress: Option<Instant>,
}

impl Model {
    /// Asks the model server for its counters.
    pub fn look(&mut self) -> Readiness {
        let answer = child::get(ENGINE_PORT, "/metrics", METRICS_LIMIT, PROBE);
        let Answer::Said(text) = answer else {
            // Stopped by its owner, or down: this alone does not tell.
            return Readiness::Unknown;
        };
        self.note(&String::from_utf8_lossy(&text), Instant::now())
    }

    /// The node monitor's passive rule: work waits and no token comes.
    fn note(&mut self, metrics: &str, now: Instant) -> Readiness {
        let read = |name: &str| counter(metrics, name);
        let (Some(tokens), Some(running), Some(queued)) = (
            read("generation_tokens_total"),
            read("num_running_reqs"),
            read("num_queue_reqs"),
        ) else {
            return Readiness::Unknown;
        };
        let moved = self.tokens.replace(tokens) != Some(tokens);
        if moved || running + queued <= 0.0 {
            self.progress = Some(now);
        }
        let since = *self.progress.get_or_insert(now);
        if now.duration_since(since) >= WEDGED {
            Readiness::Failed
        } else {
            Readiness::Passing
        }
    }
}

/// The sum of a counter over its labels, under any of the engines' names.
fn counter(metrics: &str, name: &str) -> Option<f64> {
    metrics
        .lines()
        .filter_map(|line| {
            let (series, value) = line.trim().rsplit_once(char::is_whitespace)?;
            let (engine, bare) = series.split('{').next()?.split_once(':')?;
            (matches!(engine, "ragon" | "sglang" | "vllm") && bare == name)
                .then(|| value.parse::<f64>().ok())?
        })
        .reduce(|sum, value| sum + value)
}

/// `ragon-rescue`, which is asked for the state of an update and nothing more.
#[cfg(unix)]
struct Rescue;

#[cfg(unix)]
impl rollback::Rescue for Rescue {
    fn installed(&mut self) -> bool {
        Path::new(RESCUE).exists() || Path::new(UPDATE_STATE).join("record.json").exists()
    }

    fn run(&mut self, arguments: &[&str]) -> Option<(i32, String)> {
        let line: Vec<String> = [RESCUE]
            .iter()
            .chain(arguments)
            .map(|word| (*word).to_owned())
            .collect();
        child::run(&line, LOOK)
    }
}

/// The files that `ragon update` locks while it changes this installation.
#[cfg(unix)]
pub fn update_locks(home: &Path) -> [PathBuf; 2] {
    [
        home.join(PROGRAMS).join(".install.lock"),
        Path::new(UPDATE_STATE).join("update.lock"),
    ]
}

/// What the last two steps need. `updating`: whether one of [`update_locks`] is held.
#[cfg(unix)]
pub fn finish(sample: &mut Observation, updating: Option<bool>) {
    finish_with(sample, updating, &mut Rescue);
}

/// The same, with this computer's own `ragon-rescue`.
pub fn finish_with(
    sample: &mut Observation,
    updating: Option<bool>,
    rescue: &mut impl rollback::Rescue,
) {
    match updating {
        Some(false) => rollback::observe(sample, false, rescue),
        Some(true) => sample.window = RecoveryWindow::ManualUpdate,
        None => sample.window = RecoveryWindow::Unknown,
    }
    // Whether a failed service was ever ready since the update is not recorded yet (#198), and
    // nothing proves that a boot loads no model.
    sample.rollback_allowed = false;
    sample.reboot_allowed = false;
}

#[cfg(test)]
mod tests;
