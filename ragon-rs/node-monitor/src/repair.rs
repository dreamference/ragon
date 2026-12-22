//! Restarting a dead Ragon service (specs/DREAMFERENCE_NODE_HEALTH.md N2, N3, §2): a closed list of
//! services, one incident per service and three tries for it, kept on disk so that no restart of the
//! monitor, second watcher or repeated request adds a try. Nothing here can name a model, a cache or
//! a node: a manager is only ever asked to restart a `ServiceKey`.

use crate::{Item, State, Weight};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const LEDGER_FILE: &str = "repair.json";
const LOCK_FILE: &str = "repair.lock";
const VERSION: u32 = 1;
const MAX_LEDGER_BYTES: u64 = 64 * 1024;

/// The wait before each try, from the start of the incident or the end of the try before.
pub const WAITS_S: [i64; 3] = [15, 30, 60];
pub const MAX_ATTEMPTS: usize = WAITS_S.len();
/// A service is recovered after passing this long without a gap. Until then a new failure belongs to
/// the same incident, so a service that dies again and again gets three tries and not three each time.
pub const RECOVERY_S: i64 = 600;
/// Passing samples further apart than this do not prove what happened between them.
pub const MAX_SAMPLE_GAP_S: i64 = 60;
/// How long a watcher that stopped asking still keeps the incident to itself.
pub const LEASE_S: i64 = 120;
/// Further messenger bridges that are reported, at most.
pub const MAX_BRIDGES: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceKey {
    Web,
    Index,
    Reporter,
    Chat,
    Signal,
}

pub const SERVICES: [ServiceKey; 5] = [
    ServiceKey::Web,
    ServiceKey::Index,
    ServiceKey::Reporter,
    ServiceKey::Chat,
    ServiceKey::Signal,
];

impl ServiceKey {
    pub fn parse(word: &str) -> Option<Self> {
        SERVICES.into_iter().find(|key| key.as_str() == word)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Index => "index",
            Self::Reporter => "reporter",
            Self::Chat => "chat",
            Self::Signal => "signal",
        }
    }

    pub fn systemd_unit(self) -> &'static str {
        match self {
            Self::Web => "ragon-web.service",
            Self::Index => "ragon-code-index.service",
            Self::Reporter => "ragon-node-monitor.service",
            Self::Chat => "ragon-chat.service",
            Self::Signal => "ragon-signal.service",
        }
    }

    /// Whether another node's primary may ask for it; the messenger services belong to the primary.
    pub fn remote(self) -> bool {
        matches!(self, Self::Web | Self::Index | Self::Reporter)
    }
}

/// What is watched. Only a `Service` can be restarted; a further bridge is reported and no more.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Target {
    Service(ServiceKey),
    Bridge(String),
}

impl Target {
    fn name(&self) -> String {
        match self {
            Self::Service(key) => key.as_str().to_owned(),
            Self::Bridge(name) => format!("signal@{name}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnitState {
    Passing,
    /// Not installed, not enabled or stopped on purpose.
    Off,
    /// The service manager is still working on it, its own automatic restart included.
    Starting,
    /// The service manager has given up. The reason says why Ragon must not restart it, if so.
    Failed {
        unrepairable: Option<String>,
    },
    Unknown,
}

pub trait ServiceManager {
    /// Every target that is there to be watched, read together.
    fn states(&self) -> Vec<(Target, UnitState)>;
    fn state(&self, service: ServiceKey) -> UnitState;
    /// Restarts this one service, once.
    fn restart(&self, service: ServiceKey) -> io::Result<()>;
}

/// Who asks for a repair. All of them share one incident and its three tries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Caller {
    NodeMonitor,
    PrimaryWatchdog,
    /// The primary, asking for a service of another node.
    RemotePrimary,
}

#[derive(Clone, Debug)]
pub struct Request {
    pub caller: Caller,
    pub service: ServiceKey,
    /// The incident the caller means. A remote caller must name the one this node reported.
    pub generation: Option<i64>,
    /// The same on every repeat of one request.
    pub id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Reserved, and never heard of again. The try is spent.
    Lost,
    Running,
    Starting,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    SwitchedOff,
    /// Another process holds the ledger at this moment.
    Busy,
    /// The caller may not ask for this service.
    Refused,
    /// The service is not dead.
    NotDead(UnitState),
    Unrepairable(String),
    /// The request names another incident than this open one.
    OtherIncident(i64),
    /// Another watcher repairs this incident.
    Held(Caller),
    Waiting {
        until: i64,
    },
    Attempted {
        attempt: usize,
        outcome: Outcome,
    },
    RepairFailed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempt {
    pub at: i64,
    pub request: String,
    pub caller: Caller,
    pub outcome: Outcome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    Recovered,
    /// Switched off or stopped by its owner.
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Passing {
    since: i64,
    last: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Incident {
    /// Unique and rising on a node, also after the ledger was replaced.
    pub generation: i64,
    pub opened: i64,
    pub attempts: Vec<Attempt>,
    due: i64,
    owner: Option<Caller>,
    lease_until: i64,
    passing: Option<Passing>,
    pub unrepairable: Option<String>,
    /// When the last allowed try had failed too.
    pub repair_failed: Option<i64>,
    pub ended: Option<(i64, End)>,
}

impl Incident {
    fn new(generation: i64, now: i64) -> Self {
        Self {
            generation,
            opened: now,
            attempts: Vec::new(),
            due: now + WAITS_S[0],
            owner: None,
            lease_until: now,
            passing: None,
            unrepairable: None,
            repair_failed: None,
            ended: None,
        }
    }

    fn wait(&self) -> i64 {
        WAITS_S.get(self.attempts.len()).copied().unwrap_or(0)
    }

    fn failed(&mut self, now: i64, unrepairable: Option<String>) {
        self.passing = None;
        self.unrepairable = unrepairable;
        if self.attempts.len() >= MAX_ATTEMPTS {
            self.repair_failed.get_or_insert(now);
        }
    }

    /// Whether the service has now passed long enough.
    fn passed(&mut self, now: i64) -> bool {
        let passing = self.passing.get_or_insert(Passing {
            since: now,
            last: now,
        });
        if now - passing.last > MAX_SAMPLE_GAP_S {
            passing.since = now;
        }
        passing.last = now;
        now - passing.since >= RECOVERY_S
    }

    /// The clock went back: the times are of no use, the tries that were spent stay spent.
    fn restamp(&mut self, now: i64) {
        self.due = now + self.wait();
        self.lease_until = now;
        self.passing = None;
    }

    fn item(&self, name: &str, now: i64) -> Item {
        let tries = self.attempts.len();
        let (state, detail) = if let Some((_, end)) = self.ended {
            match end {
                End::Recovered => (State::Ok, "running again".to_owned()),
                End::Stopped => (State::Off, "stopped or switched off".to_owned()),
            }
        } else if self.passing.is_some() {
            (
                State::Degraded,
                format!("running again after {tries} of {MAX_ATTEMPTS} tries, watched"),
            )
        } else if self.repair_failed.is_some() {
            (
                State::Down,
                format!("repair failed after {MAX_ATTEMPTS} tries"),
            )
        } else if let Some(reason) = &self.unrepairable {
            (State::Down, format!("failed, not restarted: {reason}"))
        } else if self.owner.is_none() {
            (State::Down, "failed, no repair started".to_owned())
        } else {
            (
                State::Down,
                format!(
                    "failed, {tries} of {MAX_ATTEMPTS} tries made, next in {} s",
                    (self.due - now).max(0)
                ),
            )
        };
        Item::new(&format!("repair:{name}"), state, Weight::Item, detail).with_values(json!({
            "generation": self.generation,
            "opened": self.opened,
            "repair_failed": self.repair_failed,
            "attempts": self.attempts.iter().map(|a| json!({"at": a.at, "outcome": a.outcome})).collect::<Vec<_>>(),
        }))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    version: u32,
    last_at: i64,
    generation: i64,
    open: BTreeMap<String, Incident>,
    /// The last ended incident of each target.
    ended: BTreeMap<String, Incident>,
}

impl Record {
    /// The open incidents and the last ended ones, the ended first.
    pub fn incidents(&self) -> impl Iterator<Item = (&str, &Incident)> {
        self.ended
            .iter()
            .chain(&self.open)
            .map(|(name, incident)| (name.as_str(), incident))
    }

    pub fn open(&self, service: ServiceKey) -> Option<&Incident> {
        self.open.get(service.as_str())
    }

    fn clock(&mut self, now: i64) {
        if now < self.last_at {
            for incident in self.open.values_mut() {
                incident.restamp(now);
            }
            self.last_at = now;
        }
    }

    /// Whether a wait, a lease or a recovery is being timed. Otherwise the time is not kept, so
    /// that a quiet node writes nothing.
    fn timing(&self, now: i64) -> bool {
        self.open.values().any(|incident| {
            incident.passing.is_some() || now < incident.due.max(incident.lease_until)
        })
    }

    fn note(&mut self, target: &Target, state: &UnitState, now: i64) {
        let name = target.name();
        match state {
            UnitState::Failed { unrepairable } => {
                if !self.open.contains_key(&name) {
                    self.generation = now.max(self.generation + 1);
                    self.open
                        .insert(name.clone(), Incident::new(self.generation, now));
                }
                if let Some(incident) = self.open.get_mut(&name) {
                    let reason = match target {
                        Target::Service(_) => unrepairable.clone(),
                        Target::Bridge(_) => Some("a further bridge is only reported".to_owned()),
                    };
                    incident.failed(now, reason);
                }
            }
            UnitState::Passing => {
                if self
                    .open
                    .get_mut(&name)
                    .is_some_and(|incident| incident.passed(now))
                {
                    self.end(&name, now, End::Recovered);
                }
            }
            UnitState::Off => self.end(&name, now, End::Stopped),
            UnitState::Starting | UnitState::Unknown => {
                if let Some(incident) = self.open.get_mut(&name) {
                    incident.passing = None;
                }
            }
        }
    }

    fn end(&mut self, name: &str, now: i64, end: End) {
        if let Some(mut incident) = self.open.remove(name) {
            incident.ended = Some((now, end));
            self.ended.insert(name.to_owned(), incident);
        }
    }

    fn valid(&self) -> bool {
        self.version == VERSION
            && self
                .open
                .values()
                .chain(self.ended.values())
                .all(|incident| {
                    incident.generation <= self.generation
                        && incident.attempts.len() <= MAX_ATTEMPTS
                })
    }
}

/// The incidents of this node. A ledger that is damaged or gone allows no try at all: it cannot say
/// how many were made.
pub struct Ledger {
    dir: PathBuf,
}

/// The ledger, locked: one repair at a time on a node.
struct Locked<'a> {
    dir: &'a Path,
    lock: File,
    stored: Record,
    record: Record,
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the repair ledger {what}"),
    )
}

fn read(path: &Path) -> io::Result<Record> {
    if std::fs::symlink_metadata(path)?.len() > MAX_LEDGER_BYTES {
        return Err(invalid("is too large"));
    }
    serde_json::from_slice::<Record>(&std::fs::read(path)?)
        .ok()
        .filter(Record::valid)
        .ok_or_else(|| invalid("cannot be read"))
}

fn owner_only(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options
}

impl Drop for Locked<'_> {
    /// A child that another thread is starting holds a copy of the file for a moment. Closing ours
    /// would leave the lock to that copy; unlocking ends it for both.
    fn drop(&mut self) {
        let _ = self.lock.unlock();
    }
}

impl Locked<'_> {
    /// Returns once the change survives a loss of power.
    fn save(&mut self, now: i64) -> io::Result<()> {
        if self.record.timing(now) {
            self.record.last_at = now;
        }
        if self.record == self.stored {
            return Ok(());
        }
        write(self.dir, &self.record)?;
        self.stored = self.record.clone();
        Ok(())
    }
}

fn write(dir: &Path, record: &Record) -> io::Result<()> {
    let path = dir.join(LEDGER_FILE);
    let partial = path.with_extension("json.partial");
    match std::fs::remove_file(&partial) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut file = owner_only(OpenOptions::new().write(true).create_new(true)).open(&partial)?;
    file.write_all(&serde_json::to_vec(record)?)?;
    file.sync_all()?;
    std::fs::rename(&partial, &path)?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}

impl Ledger {
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
        }
    }

    /// The incidents as they are; it takes no lock and changes nothing.
    pub fn view(&self) -> io::Result<Record> {
        read(&self.dir.join(LEDGER_FILE))
    }

    fn lock(&self) -> io::Result<Locked<'_>> {
        let mut lock = owner_only(
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false),
        )
        .open(self.dir.join(LOCK_FILE))?;
        lock.try_lock().map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => io::ErrorKind::WouldBlock.into(),
            std::fs::TryLockError::Error(error) => error,
        })?;
        // The lock file remembers that there was a ledger, so a lost one is not a first run.
        let used = lock.metadata()?.len() > 0;
        let record = match self.view() {
            Err(error) if error.kind() == io::ErrorKind::NotFound && !used => {
                let record = Record {
                    version: VERSION,
                    ..Record::default()
                };
                write(&self.dir, &record)?;
                record
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(invalid("is gone"));
            }
            record => record?,
        };
        if !used {
            lock.write_all(b"1")?;
            lock.sync_all()?;
        }
        Ok(Locked {
            dir: &self.dir,
            lock,
            stored: record.clone(),
            record,
        })
    }

    /// Takes one round of readings. It repairs nothing.
    pub fn observe(&self, now: i64, manager: &dyn ServiceManager) -> io::Result<Record> {
        let mut ledger = self.lock()?;
        let states = manager.states();
        ledger.record.clock(now);
        let mut bridges = 0;
        for (target, state) in &states {
            if matches!(target, Target::Bridge(_)) {
                bridges += 1;
                if bridges > MAX_BRIDGES {
                    continue;
                }
            }
            ledger.record.note(target, state, now);
        }
        // A bridge that was removed is not coming back to end its incident.
        let gone: Vec<String> = ledger
            .record
            .open
            .keys()
            .filter(|name| ServiceKey::parse(name).is_none())
            .filter(|name| !states.iter().any(|(target, _)| target.name() == **name))
            .cloned()
            .collect();
        for name in gone {
            ledger.record.end(&name, now, End::Stopped);
        }
        ledger.record.ended.retain(|name, incident| {
            ServiceKey::parse(name).is_some()
                || incident.ended.is_some_and(|(at, _)| now - at <= RECOVERY_S)
        });
        ledger.save(now)?;
        Ok(ledger.record.clone())
    }

    /// Restarts the service if it is dead and a try is due. The try is on disk before the service
    /// manager is asked, so a crash at any later point has spent it.
    pub fn request(
        &self,
        request: &Request,
        enabled: bool,
        clock: &dyn Fn() -> i64,
        manager: &dyn ServiceManager,
    ) -> io::Result<Reply> {
        if !enabled {
            return Ok(Reply::SwitchedOff);
        }
        let Request {
            caller, service, ..
        } = *request;
        if caller == Caller::RemotePrimary && (!service.remote() || request.generation.is_none()) {
            return Ok(Reply::Refused);
        }
        let mut ledger = match self.lock() {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(Reply::Busy),
            ledger => ledger?,
        };
        let name = service.as_str();
        let made = [&ledger.record.open, &ledger.record.ended]
            .into_iter()
            .filter_map(|incidents| incidents.get(name))
            .flat_map(|incident| incident.attempts.iter().enumerate())
            .find(|(_, attempt)| attempt.request == request.id);
        if let Some((index, attempt)) = made {
            return Ok(Reply::Attempted {
                attempt: index + 1,
                outcome: attempt.outcome,
            });
        }

        let now = clock();
        let target = Target::Service(service);
        let state = manager.state(service);
        ledger.record.clock(now);
        ledger.record.note(&target, &state, now);
        ledger.save(now)?;
        let (UnitState::Failed { .. }, Some(incident)) = (&state, ledger.record.open.get_mut(name))
        else {
            return Ok(Reply::NotDead(state));
        };
        if request
            .generation
            .is_some_and(|generation| generation != incident.generation)
        {
            return Ok(Reply::OtherIncident(incident.generation));
        }
        if let Some(reason) = &incident.unrepairable {
            return Ok(Reply::Unrepairable(reason.clone()));
        }
        if incident.repair_failed.is_some() {
            return Ok(Reply::RepairFailed);
        }
        if let Some(owner) = incident.owner
            && owner != caller
            && now < incident.lease_until
        {
            return Ok(Reply::Held(owner));
        }
        incident.owner = Some(caller);
        incident.lease_until = now + LEASE_S;
        if now < incident.due {
            let until = incident.due;
            ledger.save(now)?;
            return Ok(Reply::Waiting { until });
        }

        let index = incident.attempts.len();
        incident.attempts.push(Attempt {
            at: now,
            request: request.id.clone(),
            caller,
            outcome: Outcome::Lost,
        });
        incident.due = now + incident.wait();
        ledger.save(now)?;

        let asked = manager.restart(service);
        let state = manager.state(service);
        let now = clock();
        let outcome = match (&asked, &state) {
            (_, UnitState::Passing) => Outcome::Running,
            (_, UnitState::Starting) => Outcome::Starting,
            _ => Outcome::Failed,
        };
        ledger.record.clock(now);
        if let Some(incident) = ledger.record.open.get_mut(name) {
            incident.attempts[index].outcome = outcome;
            incident.due = now + incident.wait();
            incident.lease_until = now + LEASE_S;
        }
        ledger.record.note(&target, &state, now);
        ledger.save(now)?;
        Ok(Reply::Attempted {
            attempt: index + 1,
            outcome,
        })
    }

    /// What the node reports: every open incident, and for a while that one ended.
    pub fn items(&self, now: i64) -> Vec<Item> {
        match self.view() {
            Ok(record) => record
                .incidents()
                .filter(|(_, incident)| {
                    incident
                        .ended
                        .is_none_or(|(at, _)| (0..=RECOVERY_S).contains(&(now - at)))
                })
                .map(|(name, incident)| incident.item(name, now))
                .collect(),
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && !self.dir.join(LOCK_FILE).exists() =>
            {
                Vec::new()
            }
            Err(error) => vec![Item::new(
                "repair",
                State::Unknown,
                Weight::Item,
                error.to_string(),
            )],
        }
    }
}
