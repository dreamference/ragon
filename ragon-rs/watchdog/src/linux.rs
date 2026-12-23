//! The computer on Linux (spec W2, W3, W10, tracker #197): systemd, the installation's account, its
//! disk and the model server's own counters.
//!
//! The account's services are read and restarted by the node monitor's program, as that account
//! ([`crate::shared`]). Signal is a system service and is restarted from here. Everything reads as
//! unknown, and nothing is done, unless this runs as the system account for a home that belongs to an
//! ordinary one.
//!
//! What this computer cannot do is said, never tried: the manual model start has no way to make its
//! safety check alone, so the model is watched and never started. The rollback (#198) and a restart of
//! the computer are refused.

use crate::child::{self, Answer};
use crate::program::{role, settings};
use crate::repair::{Control, Machine, Pressure, Turn, Unit};
use crate::service::Platform;
use crate::shared::{self, Monitor};
use crate::{
    Action, Observation, RECOVERY_S, Readiness, RecoveryWindow, RequestResult, Role, Service,
    manifest, rollback,
};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const LOOK: Duration = Duration::from_secs(10);
/// Longer than the node monitor waits for systemd.
const RESTART: Duration = Duration::from_secs(60);
const SETTLE: Duration = Duration::from_secs(30);
const PROBE: Duration = Duration::from_secs(3);
/// A web server that takes connections and answers none for this long hangs. A slow start is over by
/// then, and one long pause is not a fault.
const HUNG: Duration = Duration::from_secs(60);
/// Requests waiting and no new token for this long, as the node monitor has it.
const WEDGED: Duration = Duration::from_secs(60);
/// systemd refuses a start right after the ones that used up its own tries.
const SIGNAL_WAIT: Duration = Duration::from_secs(15);

const SYSTEMCTL: &str = "/usr/bin/systemctl";
const PROGRAMS: &str = ".local/share/dreamference/ragon/bin";
const WEB_PORT: u16 = 3100;
const ENGINE_PORT: u16 = 18000;
const METRICS_LIMIT: usize = 256 * 1024;

const SIGNAL_FILE: &str = "/etc/systemd/system/ragon-signal.service";
const SIGNAL_PROGRAM: &str = "/usr/local/lib/ragon/ragon-signal";
const RESCUE: &str = "/usr/local/lib/ragon-generations/ragon-rescue";
/// The guard of update rollback starts the unit's own command from the installed version.
const GUARDED_WEB: &str = "--start=user.ragon-web.service";
const UPDATE_STATE: &str = "/var/lib/ragon-update";

const GIB: u64 = 1 << 30;

pub struct Linux {
    home: PathBuf,
    locked: Option<bool>,
    /// Since when the web server takes connections and answers none.
    silent: Option<Instant>,
    signal: Signal,
    model: Model,
    requests: u64,
}

/// The one try that Signal gets for each incident; the account's services share theirs (N3).
#[derive(Default)]
struct Signal {
    failed: Option<Instant>,
    passing: Option<Instant>,
    tried: bool,
}

#[derive(Default)]
struct Model {
    tokens: Option<f64>,
    progress: Option<Instant>,
}

/// The installation's account, as its programs are run.
struct Account {
    user: u32,
    group: u32,
    home: PathBuf,
}

impl Account {
    fn run(&self, command: &[&str], limit: Duration) -> Option<(i32, String)> {
        let mut line = shared::as_account(self.user, self.group, &self.home);
        line.extend(command.iter().map(|word| (*word).to_owned()));
        child::run(&line, limit)
    }
}

impl Monitor for Account {
    fn run(&mut self, arguments: &[&str]) -> Option<(i32, String)> {
        let program = self.home.join(PROGRAMS).join("ragon-node-monitor");
        let mut line = shared::command(program.to_str()?, self.user, self.group, &self.home);
        line.extend(arguments.iter().map(|word| (*word).to_owned()));
        let limit = if arguments.contains(&"--restart") {
            RESTART
        } else {
            LOOK
        };
        child::run(&line, limit)
    }
}

impl Linux {
    pub fn new(home: PathBuf) -> Self {
        Self {
            home,
            locked: None,
            silent: None,
            signal: Signal::default(),
            model: Model::default(),
            requests: 0,
        }
    }

    /// Looked up each time. A home of the system account names no ordinary one to repair for.
    fn account(&self) -> Option<Account> {
        if !rustix::process::geteuid().is_root() {
            return None;
        }
        let home = fs::symlink_metadata(&self.home).ok()?;
        (home.is_dir() && home.uid() != 0).then(|| Account {
            user: home.uid(),
            group: home.gid(),
            home: self.home.clone(),
        })
    }

    /// The web server runs. Only one that takes connections and stays silent hangs: a port that is
    /// closed, or not known, proves nothing.
    fn web(&mut self, account: &Account) -> Unit {
        let shown = account.run(
            &[
                &format!("XDG_RUNTIME_DIR=/run/user/{}", account.user),
                SYSTEMCTL,
                "--user",
                "show",
                "-p",
                "ExecStart",
                manifest::identity(Platform::Linux, Service::Web).name,
            ],
            LOOK,
        );
        let port = shown
            .filter(|(code, _)| *code == 0)
            .and_then(|(_, text)| web_port(&text));
        let answer = port.map(|port| child::get(port, "/healthz", 1, PROBE));
        match answer {
            Some(Answer::Said(_)) => {
                self.silent = None;
                Unit::Passing
            }
            Some(Answer::Silent) => {
                if self.silent.get_or_insert_with(Instant::now).elapsed() >= HUNG {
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

    fn signal(&mut self) -> Unit {
        let name = manifest::identity(Platform::Linux, Service::Signal).name;
        let unit = system_show(name).map_or(Unit::Unknown, |shown| signal_unit(&shown));
        self.signal.note(unit, Instant::now());
        unit
    }

    fn restart_signal(&mut self) -> RequestResult {
        self.signal.tried = true;
        let commands = manifest::restart_commands(Platform::Linux, Service::Signal);
        let done = commands
            .into_iter()
            .flatten()
            .all(|command| child::run(&command, RESTART).is_some_and(|(code, _)| code == 0));
        if done {
            RequestResult::Submitted
        } else {
            RequestResult::Failed
        }
    }

    /// Whether `ragon update` holds a lock of this installation. Read from the kernel's own list, so
    /// that looking never stands in an update's way.
    fn updating(&self) -> Option<bool> {
        let locks = fs::read_to_string("/proc/locks").ok()?;
        let files = [
            self.home.join(PROGRAMS).join(".install.lock"),
            Path::new(UPDATE_STATE).join("update.lock"),
        ];
        Some(
            files.iter().any(|file| {
                fs::symlink_metadata(file).is_ok_and(|file| is_locked(&locks, file.ino()))
            }),
        )
    }
}

impl Machine for Linux {
    fn platform(&self) -> Platform {
        Platform::Linux
    }

    /// With the switch: this is asked again right before every action.
    fn role(&mut self) -> Role {
        if settings(&self.home).primary_watchdog {
            role(&self.home)
        } else {
            Role::Unknown
        }
    }

    fn now(&mut self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs())
    }

    fn boot(&mut self) -> u64 {
        fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .ok()
            .and_then(|id| u64::from_str_radix(id.replace('-', "").get(..16)?, 16).ok())
            .unwrap_or(0)
    }

    fn unit(&mut self, service: Service) -> Unit {
        let Some(mut account) = self.account() else {
            return Unit::Unknown;
        };
        if service == Service::Signal {
            return self.signal();
        }
        let unit = shared::unit(&mut account, service);
        match (service, unit) {
            (Service::Web, Unit::Passing) => self.web(&account),
            (Service::Web, _) => {
                self.silent = None;
                unit
            }
            _ => unit,
        }
    }

    fn turn(&mut self, service: Service, unit: Unit) -> Turn {
        match self.account() {
            None => Turn::Unknown,
            Some(_) if service == Service::Signal => self.signal.turn(Instant::now()),
            Some(mut account) => shared::turn(&mut account, service, unit),
        }
    }

    fn restart(&mut self, service: Service, unit: Unit) -> RequestResult {
        // One step may restart several services, which takes time: the owner may have switched off.
        let account = self.account().filter(|_| self.role() == Role::Primary);
        let Some(mut account) = account else {
            return RequestResult::Refused;
        };
        if service == Service::Signal {
            return self.restart_signal();
        }
        self.requests += 1;
        let id = format!("watchdog-{}-{}", self.now(), self.requests);
        let result = shared::restart(&mut account, service, unit, &id);
        if service == Service::Web {
            self.silent = None;
        }
        result
    }

    fn settled(&mut self, service: Service) -> bool {
        let end = Instant::now() + SETTLE;
        loop {
            if self.unit(service) == Unit::Passing {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
            thread::sleep(Duration::from_secs(1));
        }
    }

    fn has(&mut self, control: Control) -> bool {
        match control {
            Control::ServiceManager => {
                Path::new("/run/systemd/system").is_dir() && self.account().is_some()
            }
            Control::LockedMemory => *self.locked.get_or_insert_with(|| {
                use rustix::mm::{MlockAllFlags, mlockall};
                let all = MlockAllFlags::CURRENT | MlockAllFlags::FUTURE | MlockAllFlags::ONFAULT;
                rustix::process::geteuid().is_root() && mlockall(all).is_ok()
            }),
            Control::MemoryPriority => fs::read_to_string("/proc/self/oom_score_adj")
                .is_ok_and(|score| score.trim() == "-1000"),
            Control::MemoryPressure => self.pressure().is_some(),
            // The manual start checks and guards in one go. There is no way to ask for the check alone.
            Control::StartCheck | Control::LoadGuard => false,
        }
    }

    fn pressure(&mut self) -> Option<Pressure> {
        let low = low_pressure(&fs::read_to_string("/proc/pressure/memory").ok()?)?;
        Some(Pressure {
            low,
            at: self.now(),
        })
    }

    /// The home's own volume: only there can the listed caches make room.
    fn disk(&mut self) -> Readiness {
        if self.account().is_none() {
            return Readiness::Unknown;
        }
        match rustix::fs::statvfs(&self.home) {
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

    fn home(&mut self) -> (PathBuf, u32) {
        // No file belongs to the highest number, so without an account there is no cache.
        let user = self.account().map_or(u32::MAX, |account| account.user);
        (self.home.clone(), user)
    }

    fn model(&mut self) -> Readiness {
        if self.account().is_none() {
            return Readiness::Unknown;
        }
        let answer = child::get(ENGINE_PORT, "/metrics", METRICS_LIMIT, PROBE);
        let Answer::Said(text) = answer else {
            // Stopped by its owner, or down: this alone does not tell.
            return Readiness::Unknown;
        };
        self.model
            .note(&String::from_utf8_lossy(&text), Instant::now())
    }

    fn start_check(&mut self) -> bool {
        false
    }

    fn start_model(&mut self) -> RequestResult {
        RequestResult::Refused
    }

    fn finish(&mut self, sample: &mut Observation) {
        match self.updating() {
            Some(false) => rollback::observe(sample, false, &mut Rescue),
            Some(true) => sample.window = RecoveryWindow::ManualUpdate,
            None => sample.window = RecoveryWindow::Unknown,
        }
        // Whether a failed service was ever ready since the update is not recorded yet (#198), and
        // nothing proves that a boot loads no model.
        sample.rollback_allowed = false;
        sample.reboot_allowed = false;
    }

    fn escalate(&mut self, _action: Action) -> RequestResult {
        RequestResult::Refused
    }
}

impl Signal {
    fn note(&mut self, unit: Unit, now: Instant) {
        match unit {
            Unit::Dead => {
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

    fn turn(&self, now: Instant) -> Turn {
        match self.failed {
            _ if self.tried => Turn::Spent,
            Some(since) if now.duration_since(since) >= SIGNAL_WAIT => Turn::Free,
            _ => Turn::Later,
        }
    }
}

impl Model {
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
struct Rescue;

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

fn system_show(name: &str) -> Option<BTreeMap<String, String>> {
    const PROPERTIES: &str =
        "LoadState,ActiveState,UnitFileState,FragmentPath,DropInPaths,ExecStart";
    let line = [SYSTEMCTL, "show", "--all", "-p", PROPERTIES, "--", name].map(str::to_owned);
    let (_, text) = child::run(&line, LOOK).filter(|(code, _)| *code == 0)?;
    let mut shown = BTreeMap::new();
    for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
        // A second command under one name is a unit that Ragon did not write.
        shown
            .entry(key.to_owned())
            .and_modify(|text: &mut String| text.push('\n'))
            .or_insert_with(|| value.to_owned());
    }
    Some(shown)
}

/// As the node monitor reads the account's units. A stop by the owner is off, not dead.
fn signal_unit(shown: &BTreeMap<String, String>) -> Unit {
    let get = |key: &str| shown.get(key).map_or("", String::as_str);
    if get("LoadState") != "loaded"
        || !matches!(get("UnitFileState"), "enabled" | "enabled-runtime")
    {
        return Unit::Off;
    }
    let program = format!("{{ path={SIGNAL_PROGRAM} ; argv[]={SIGNAL_PROGRAM} serve ");
    if get("FragmentPath") != SIGNAL_FILE
        || !get("DropInPaths").is_empty()
        || !get("ExecStart").starts_with(&program)
        || get("ExecStart").contains('\n')
    {
        return Unit::Unmanaged;
    }
    match get("ActiveState") {
        "active" => Unit::Passing,
        "inactive" => Unit::Off,
        "failed" => Unit::Dead,
        "activating" | "deactivating" | "reloading" => Unit::Starting,
        _ => Unit::Unknown,
    }
}

/// The port in the one command of Ragon's own unit, behind its guard or not, or `None` for any other text.
fn web_port(shown: &str) -> Option<u16> {
    let mut lines = shown
        .lines()
        .filter_map(|line| line.strip_prefix("ExecStart="));
    let line = lines.next().filter(|_| lines.next().is_none())?;
    let words: Vec<&str> = line
        .split_once(" ; argv[]=")?
        .1
        .split_once(" ; ")?
        .0
        .split_whitespace()
        .collect();
    let words = match words.as_slice() {
        [RESCUE, GUARDED_WEB, "--", own @ ..] => own,
        own => own,
    };
    let options = words.get(1..)?.strip_prefix(&["web", "serve"])?;
    match options.iter().position(|word| *word == "--port") {
        Some(index) => options.get(index + 1)?.parse().ok(),
        None => Some(WEB_PORT),
    }
}

/// Whether a whole-file lock on this file is held: `1: FLOCK ADVISORY WRITE 12 08:02:345 0 EOF`.
fn is_locked(locks: &str, inode: u64) -> bool {
    locks.lines().any(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        // A process that waits for the lock has `->` there and means that another one holds it.
        words.contains(&"FLOCK")
            && words.contains(&"WRITE")
            && words
                .iter()
                .filter_map(|word| word.rsplit_once(':'))
                .any(|(device, file)| device.contains(':') && file.parse() == Ok(inode))
    })
}

/// The node monitor's limits: neither warning holds.
fn low_pressure(text: &str) -> Option<bool> {
    let full = text.lines().find(|line| line.starts_with("full "))?;
    let read = |key: &str| -> Option<f64> {
        full.split_whitespace()
            .find_map(|word| word.strip_prefix(key)?.parse().ok())
    };
    Some(read("avg10=")? < 5.0 && read("avg60=")? < 5.0)
}

/// Below the node monitor's 15 GiB, or below a twentieth of a volume that is small.
fn is_full(total: u64, free: u64) -> bool {
    free < (total / 20).min(15 * GIB)
}

#[cfg(test)]
mod tests;
