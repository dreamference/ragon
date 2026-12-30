//! The scheduler (specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §4.2, §4.5, §4.9).
//!
//! [`Scheduler::tick`] is the whole decision: given the clock and a [`Machine`] it computes the
//! runs due since the last tick, applies admission and catch-up, starts the runs and writes
//! `scheduler.json`. It owns no thread and no clock, so the tests of §6.2 drive it with a fake
//! clock and a fake machine.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;

use ragon_automations::{
    AutomationError,
    AutomationFile, AutomationKind, AutomationStatus, AutomationStore, LoadedAutomation, NightRole, Result, RunRecord, RunState, SchedulerState,
    Sidecar, due_between, local_date_iso, make_run_id, next_due_time, resolve_anchor_ms,
};
use serde::{Deserialize, Serialize};

use crate::place::Place;

/// A queued standalone run waits this long for a free slot, then is skipped with "node busy" (§4.5).
pub const SLOT_WAIT_MS: i64 = 30 * 60_000;
/// A run is retried this often while the model server is down (§4.5).
pub const MODEL_RETRY_MS: i64 = 5 * 60_000;
/// ... for this long, then skipped with "model down".
pub const MODEL_WINDOW_MS: i64 = 30 * 60_000;
/// How long a run waits for a session the engine does not offer before the inbox says so.
pub const POOL_NOTE_MS: i64 = 5 * 60_000;
/// A run that waits for its place among the machine's agent runs asks again after this long; the
/// queue passes over a run that nobody has asked for in two minutes.
pub const PLACE_RETRY_MS: i64 = 15_000;
/// A due time this far behind the clock is a catch-up, not an on-time firing.
pub const ON_TIME_GRACE_MS: i64 = 2 * 60_000;
/// The longest the loop sleeps (edits are noticed by the next tick when nothing wakes it).
pub const MAX_SLEEP_MS: i64 = 10_000;
/// Skips in a row that raise one inbox item (§4.5).
pub const SKIP_STREAK: usize = 3;

/// A clock this far behind the last tick was set back; less is ordinary drift.
pub const CLOCK_STEP_TOLERANCE_MS: i64 = 5 * 60_000;
/// Missed times of one automation that get a record of their own; one more record names the earlier ones.
pub const MAX_MISSED_RECORDS: usize = 100;
const MISSED_SUMMARY: &str = "earlier times missed";

pub const REASON_BENCHMARK: &str = "benchmark running";
/// A "run now" is refused while a benchmark holds the machine; it does not wait and is not caught up.
pub const REASON_BENCHMARK_MANUAL: &str = "benchmark running: run now refused";
pub const REASON_OTHER_MACHINE: &str = "this automation runs on another machine";
pub const REASON_DELETED: &str = "this automation is gone";
pub const REASON_QUEUED: &str = "a run of this automation is already queued";
/// The inbox note of a run held back by the benchmark gate (AU-7); the run itself starts when it opens.
pub const NOTE_GATE_WAIT: &str = "held back by a benchmark; it runs after the benchmark ends";
/// Sessions of the node's pool kept free for people (AU-3).
pub const PEOPLE_SESSIONS: usize = 2;
pub const REASON_BUSY: &str = "node busy";
/// Why a run found no room while the engine, which has a session pool, did not report it.
pub const REASON_POOL_UNANSWERED: &str = "the model server did not say how many sessions it has";
/// Why a run finds no room on an engine whose sessions are all kept for people.
pub const REASON_POOL_SMALL: &str = "every session of the model server is kept for people";
/// The inbox notes of a run that waits for one of the two reasons above; not a run.
pub const NOTE_POOL_UNANSWERED: &str = "waiting: the model server did not say how many sessions it has; the run is skipped after 30 minutes without an answer";
pub const NOTE_POOL_SMALL: &str = "waiting: every session of the model server is kept for people; it needs more than two";
pub const REASON_MODEL_DOWN: &str = "model down";
pub const REASON_STILL_RUNNING: &str = "the previous run is still running";
pub const REASON_THREAD_MID_TURN: &str = "the target thread is mid-turn";
pub const REASON_NO_LIVE_APP_SERVER: &str = "no live app-server";
pub const REASON_MISSED_WHILE_OFF: &str = "the machine or the scheduler was off at the due time";
pub const REASON_INTERRUPTED: &str = "interrupted";
pub const REASON_ALREADY_QUEUED_PREFIX: &str = "already queued on ";

/// What the engine says of its model session pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionPool {
    /// ragon-serve reports this many sessions.
    Known(usize),
    /// The engine answers and never reports a pool (SGLang, vLLM, llama.cpp, Ollama, LM Studio): `max_parallel` is the limit.
    NotReported,
    /// Nobody may ask it here: the server is inside the VPN, where only a run's own `ragon` proves who is there,
    /// or it refuses a caller without a token. `max_parallel` is the limit, as no later try learns more.
    MayNotAsk,
    /// No usable answer just now: nothing starts, so no run can take a session that belongs to a person.
    Unanswered,
}

/// What the scheduler needs to know about this machine, and the way to start a run.
pub trait Machine {
    /// Whether `/airgapped` is `on`, or cannot be told, where the automation works: a result
    /// written then never goes to a messenger.
    fn airgapped(&self, _file: Option<&AutomationFile>) -> bool {
        true
    }
    /// Called at the start of every tick: forget the runs that ended.
    fn refresh(&mut self) {}
    /// The current local time zone, when the machine can identify it.
    fn local_timezone(&self) -> Option<String> {
        None
    }
    /// Runs holding a slot now: of the `night` kind when `night`, else `cron` and `heartbeat`.
    /// It counts every run [`Machine::start`] was asked for and that has not ended.
    fn running(&self, night: bool) -> usize;
    /// Whether this automation has a run in flight (a heartbeat never runs twice at once).
    fn automation_running(&self, automation_id: &str) -> bool;
    /// Whether any heartbeat targeting `thread_id` has a run in flight (never two at once on one thread, §4.5).
    fn thread_running(&self, _thread_id: &str) -> bool {
        false
    }
    /// Whether `thread_id` is currently mid-turn in the local app-server (§4.5).
    fn thread_mid_turn(&self, _thread_id: &str) -> bool {
        false
    }
    /// Why a benchmark or a GPU window holds the machine, or `None`.
    fn benchmark(&self) -> Option<String>;
    /// The node's model session pool (AU-3): runs at once are the pool minus two.
    fn session_pool(&self) -> SessionPool {
        SessionPool::Unanswered
    }
    /// Whether the model server answers its health check.
    fn model_up(&self) -> bool;
    /// Why a run is skipped whose model server did not answer for too long.
    fn model_down_reason(&self) -> String {
        REASON_MODEL_DOWN.to_string()
    }
    /// Why the automation's project cannot be used (missing, not a directory), or `None`.
    fn project_problem(&self, file: &AutomationFile) -> Option<String>;
    /// Why the run must not start for a reason the runner knows (`/airgapped on` and full access,
    /// Q12), or `None`. The default knows none.
    fn launch_blocker(&self, _file: &AutomationFile, _sidecar: &Sidecar) -> Option<String> {
        None
    }
    /// Whether `requirements.toml` turns automations off (`[features] in_app_local_automation =
    /// false`, spec §1 row 2). While it does, nothing is scheduled: no run starts and no record
    /// is written, not even a skipped one. The default is "not disabled".
    fn automations_disabled(&self) -> bool {
        false
    }
    /// The machine's own node identity, whatever name this start was given. The default knows none.
    fn identity(&self) -> Option<String> {
        None
    }
    /// Whether a run recorded in flight still has a live process (after a restart).
    fn run_alive(&self, _record: &RunRecord) -> bool {
        false
    }
    /// Asks for a place among the machine's agent runs (cloud tasks, Night Shift and automations share
    /// one cap). A machine without that queue has room.
    fn place(&mut self, _run_id: &str) -> Place {
        Place::Start
    }
    /// Gives up the turn of a run that waited for its place and will not start.
    fn leave(&mut self, _run_id: &str) {}
    /// Starts the run whose record is already written in state `starting`.
    ///
    /// # Errors
    /// The reason the runner could not be started.
    fn start(&mut self, file: &AutomationFile, sidecar: &Sidecar, record: &RunRecord) -> std::result::Result<(), String>;
    /// Starts a selected project of a standalone firing. Index zero is the default project.
    fn start_project(&mut self, file: &AutomationFile, sidecar: &Sidecar, record: &RunRecord, project_index: usize) -> std::result::Result<(), String> {
        if project_index == 0 {
            self.start(file, sidecar, record)
        } else {
            Err(format!("the runner cannot start project number {project_index}"))
        }
    }
}

/// The scheduler's settings.
#[derive(Clone, Debug)]
pub struct Settings {
    /// This machine's name; the sidecar's `node` of every automation it owns (§4.3).
    pub machine: String,
    /// The IANA zone the schedule's local times are in.
    pub timezone: String,
    /// `[automations] max_parallel`: runs at once of the `cron` and `heartbeat` kinds (1-2) on an engine
    /// that reports no session pool, or whose pool may not be asked. On any other the cap is the pool minus the sessions kept for people (AU-3).
    pub max_parallel: usize,
    /// `[automations] heartbeat_floor_minutes` (Q5).
    pub heartbeat_floor_minutes: u32,
}

impl Settings {
    /// The defaults of §4.9 for a machine and a zone.
    pub fn new(machine: impl Into<String>, timezone: impl Into<String>) -> Self {
        Self {
            machine: machine.into(),
            timezone: timezone.into(),
            max_parallel: 1,
            heartbeat_floor_minutes: ragon_automations::DEFAULT_HEARTBEAT_FLOOR_MINUTES,
        }
    }

    /// Loads `[automations]` overrides (`max_parallel`, `heartbeat_floor_minutes`) from
    /// `<codex_home>/config.toml`, enforcing §4.9's bounds (`max_parallel` in `1..=2`,
    /// `heartbeat_floor_minutes >= 5`).
    pub fn load(
        codex_home: &std::path::Path,
        machine: impl Into<String>,
        timezone: impl Into<String>,
    ) -> Self {
        let mut settings = Self::new(machine, timezone);
        if let Ok(raw) = std::fs::read_to_string(codex_home.join("config.toml")) {
            let mut in_automations = false;
            for line in raw.lines() {
                let code = strip_toml_comment(line).trim();
                if code.is_empty() {
                    continue;
                }
                if let Some(section) = code.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                    in_automations = section.trim() == "automations";
                    continue;
                }
                if !in_automations {
                    continue;
                }
                let Some((key, val)) = code.split_once('=') else { continue };
                match key.trim() {
                    "max_parallel" => {
                        if let Ok(n) = val.trim().parse::<usize>() {
                            settings.max_parallel = n.clamp(1, 2);
                        }
                    }
                    "heartbeat_floor_minutes" => {
                        if let Ok(n) = val.trim().parse::<u32>() {
                            settings.heartbeat_floor_minutes =
                                n.max(ragon_automations::DEFAULT_HEARTBEAT_FLOOR_MINUTES);
                        }
                    }
                    _ => {}
                }
            }
        }
        settings
    }
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '#' if !in_single && !in_double => return &line[..idx],
            _ => {}
        }
    }
    line
}

/// A "run now" asked through the API, taken up by the next tick.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualRun {
    pub automation_id: String,
    pub run_id: String,
}

/// Where the accepted "run now" requests are kept, one file each, until the run id has a record.
/// Every tick reads them, so a restart, a failed tick, a request another process accepted and a
/// record that could not be written do not lose a run id the API answered with.
fn requests_dir(store: &AutomationStore) -> PathBuf {
    store.sidecars_root().join(".requests")
}

fn request_path(store: &AutomationStore, run_id: &str) -> PathBuf {
    requests_dir(store).join(format!("{run_id}.json"))
}

fn save_request(store: &AutomationStore, run: &ManualRun) -> Result<()> {
    std::fs::create_dir_all(requests_dir(store))?;
    let path = request_path(store, &run.run_id);
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string(run).map_err(|err| AutomationError::Json(err.to_string()))?;
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

fn saved_requests(store: &AutomationStore) -> Vec<ManualRun> {
    let Ok(entries) = std::fs::read_dir(requests_dir(store)) else { return Vec::new() };
    let mut runs: Vec<ManualRun> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "json"))
        .filter_map(|path| serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok())
        .collect();
    runs.sort_by(|a, b| a.run_id.cmp(&b.run_id));
    runs
}

/// Saves a "run now" unless one of the same automation already waits; `false` then. The look and the
/// save are one step for every process that asks: the API of any web server and the command line.
pub(crate) fn admit_request(store: &AutomationStore, run: &ManualRun) -> Result<bool> {
    let _alone = crate::host::lock_file(&store.sidecars_root().join(".requests.lock"))?;
    // A request whose run has its record is done; the next tick removes it.
    let waits = |saved: &ManualRun| saved.automation_id == run.automation_id && store.load_run(&saved.automation_id, &saved.run_id).is_err();
    if saved_requests(store).iter().any(waits) {
        return Ok(false);
    }
    save_request(store, run)?;
    Ok(true)
}

/// Leaves a "run now" in the store for the loop that runs on it, which takes it on its next look, at
/// most [`MAX_SLEEP_MS`] later. Returns the run id; `None` when no loop runs, and then nothing is left.
///
/// # Errors
/// A request of this automation already waits, or the request could not be saved.
pub fn leave_run_request(codex_home: &std::path::Path, automation_id: &str, now_ms: i64) -> Option<std::result::Result<String, String>> {
    let store = AutomationStore::new(codex_home);
    if !crate::host::loop_runs(&store) {
        return None;
    }
    let run = ManualRun { automation_id: automation_id.to_string(), run_id: ragon_automations::make_run_id(now_ms) };
    Some(match admit_request(&store, &run) {
        Ok(true) => Ok(run.run_id),
        Ok(false) => Err("a run of this automation is already waiting to start".to_string()),
        Err(err) => Err(format!("the run request could not be saved: {err}")),
    })
}

/// Requests from outside the loop (the API's `run`).
#[derive(Default)]
pub struct Control {
    manual: Mutex<Vec<ManualRun>>,
}

impl Control {
    /// Asks for a run of the automation outside its schedule, under the run id the caller names.
    /// Returns `false` when a run of this automation is already waiting to be taken up.
    pub fn request_run(&self, automation_id: &str, run_id: &str) -> bool {
        matches!(self.request_saved_run(automation_id, run_id, |_| Ok(true)), Ok(true))
    }

    /// As [`Control::request_run`], with the request handed to `admit` before any tick can take it.
    /// A request that is not admitted is not taken.
    pub(crate) fn request_saved_run(&self, automation_id: &str, run_id: &str, admit: impl FnOnce(&ManualRun) -> Result<bool>) -> Result<bool> {
        let Ok(mut manual) = self.manual.lock() else { return Ok(false) };
        if manual.iter().any(|queued| queued.automation_id == automation_id) {
            return Ok(false);
        }
        let run = ManualRun { automation_id: automation_id.to_string(), run_id: run_id.to_string() };
        if !admit(&run)? {
            return Ok(false);
        }
        manual.push(run);
        Ok(true)
    }

    /// Takes the manual runs awaiting the scheduler's next tick.
    pub fn take_requested(&self) -> Vec<ManualRun> {
        self.manual.lock().map(|mut manual| std::mem::take(&mut *manual)).unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Wait {
    Slot,
    Automation,
    Model,
    Gate,
}

/// A run that passed its due time and is not yet started: the FIFO queue of §4.5.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Pending {
    automation_id: String,
    #[serde(default)]
    project_index: Option<usize>,
    scheduled_ms: i64,
    first_ms: i64,
    next_check_ms: i64,
    wait: Wait,
    #[serde(default)]
    run_id: Option<String>,
    #[serde(default)]
    manual: bool,
    /// The inbox note of the gate wait was written (AU-7).
    #[serde(default)]
    gate_noted: bool,
    /// The inbox note of a wait for the engine's sessions was written.
    #[serde(default)]
    pool_noted: bool,
    /// Whether the run stands in the machine's queue of agent runs, under `run_id`.
    #[serde(default)]
    in_line: bool,
    /// Why the queue could not be asked, for the record of a run that waited too long.
    #[serde(default)]
    unanswered: Option<String>,
    /// A later project held behind the one before it: its slot or model wait has not started.
    #[serde(default)]
    behind: bool,
    /// The run has ended and this record of it could not be written yet: it only waits for that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ending: Option<Box<RunRecord>>,
}

enum Decision {
    Start,
    Wait(Wait),
    /// Waits for a session that the engine does not offer; the inbox note that says so.
    NoSession(&'static str),
    Skip(String),
}

/// What one tick did, for the tests and the loop.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TickReport {
    pub started: Vec<String>,
    /// `(automation id, reason)` of every skip written.
    pub skipped: Vec<(String, String)>,
    /// Missed times recorded.
    pub missed: usize,
    /// Runs recorded `failed` because a restart interrupted them.
    pub interrupted: usize,
    /// "Run now" requests that another process left in the store and this tick took.
    pub taken: Vec<ManualRun>,
    /// Problems that did not stop the tick (an invalid RRULE).
    pub errors: Vec<String>,
    /// When the loop should tick next, at the latest.
    pub next_wake_ms: i64,
}

pub struct Scheduler {
    store: AutomationStore,
    settings: Settings,
    booted: bool,
    last_tick_ms: Option<i64>,
    /// Per automation, the time from which due times are looked for next.
    armed: HashMap<String, i64>,
    queue: Vec<Pending>,
    /// Every (automation, scheduled time) with a record: a time already in the history never fires twice.
    seen: HashSet<(String, i64)>,
    /// Times skipped for a benchmark and not yet caught up, per automation.
    deferred: BTreeMap<String, BTreeSet<i64>>,
    /// The last write of the queue failed: what is on disk is older than the queue.
    queue_unsaved: bool,
    /// Records that the first tick could not read: (automation, run).
    unread: Vec<(String, String)>,
    /// When the newest of an automation's records that the first tick could not read was made: a due time up to
    /// then may be the one it is of.
    unread_made: HashMap<String, i64>,
}

impl Scheduler {
    pub fn new(store: AutomationStore, settings: Settings) -> Self {
        Self { store, settings, booted: false, last_tick_ms: None, armed: HashMap::new(), queue: Vec::new(), seen: HashSet::new(), deferred: BTreeMap::new(), queue_unsaved: false, unread: Vec::new(), unread_made: HashMap::new() }
    }

    pub fn store(&self) -> &AutomationStore {
        &self.store
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    fn queue_path(&self) -> PathBuf {
        self.store.sidecars_root().join("queue.json")
    }

    fn save_queue(&mut self) -> Result<()> {
        let written = self.write_queue();
        self.queue_unsaved = written.is_err();
        written.map_err(|err| self.about_the_queue("written", &err))
    }

    fn write_queue(&self) -> Result<()> {
        let path = self.queue_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string(&self.queue).map_err(|err| AutomationError::Json(err.to_string()))?)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// The stored queue. One that is there and cannot be read or decoded may hold accepted requests: it is an
    /// error, not an empty queue, and it is never written over.
    fn stored_queue(&self) -> Result<Vec<Pending>> {
        let text = match std::fs::read_to_string(self.queue_path()) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(self.about_the_queue("read", &err.into())),
        };
        serde_json::from_str(&text).map_err(|err| {
            AutomationError::Json(format!("{} is damaged ({err}); no automation runs until it is repaired, or moved away to start with an empty queue", self.queue_path().display()))
        })
    }

    fn about_the_queue(&self, what: &str, err: &AutomationError) -> AutomationError {
        AutomationError::Io(format!("{} could not be {what}: {err}", self.queue_path().display()))
    }

    fn forget_requests(&self, runs: &[ManualRun]) {
        for run in runs {
            let _ = std::fs::remove_file(request_path(&self.store, &run.run_id));
        }
    }

    /// Whether the run id has a record. One that cannot be read counts: it is written before the run starts.
    fn recorded(&self, automation_id: &str, run_id: &str) -> std::io::Result<bool> {
        match self.store.run_record_path(automation_id, run_id).metadata() {
            Ok(metadata) => Ok(metadata.is_file()),
            Err(err) if matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// The accepted requests whose run id has no record yet. One that has it is consumed here, as
    /// is one of an automation that is gone from the store: the store takes no record for it.
    fn unrecorded_requests(&self) -> Vec<ManualRun> {
        let gone = |dir: PathBuf| matches!(dir.try_exists(), Ok(false));
        let (done, open): (Vec<_>, Vec<_>) = saved_requests(&self.store).into_iter().partition(|run| {
            let id = &run.automation_id;
            matches!(self.recorded(id, &run.run_id), Ok(true)) || (gone(self.store.automation_dir(id)) && gone(self.store.sidecar_dir(id)))
        });
        self.forget_requests(&done);
        open
    }

    /// First tick after a start: loads the history, the queue, and marks the runs a restart
    /// interrupted `failed` ("interrupted"); they are never rerun (the history key blocks it).
    fn boot(&mut self, machine: &dyn Machine, now_ms: i64, report: &mut TickReport) -> Result<()> {
        if let Err(err) = crate::host::take_over_local(&self.store, &self.settings.machine, machine.identity().as_deref()) {
            report.errors.push(format!("the automations made before this machine had a node identity could not be taken over: {err}"));
        }
        let mut summaries: Vec<(String, i64)> = Vec::new();
        let mut unwritten: Vec<Pending> = Vec::new();
        // First of all: without the queue nothing is known about the requests in it.
        let mut queue = self.stored_queue()?;
        // Due times that a run was started for; a skip or a note of a wait is none.
        let mut ran: HashSet<(String, i64)> = HashSet::new();
        let (records, unread) = self.store.list_runs_and_unread(None)?;
        for record in records {
            if !matches!(record.state, RunState::Skipped | RunState::Missed) {
                ran.insert((record.automation_id.clone(), record.scheduled_at_ms));
            }
            if record.state == RunState::Missed && record.error.as_deref().is_some_and(|text| text.contains(MISSED_SUMMARY)) {
                summaries.push((record.automation_id.clone(), record.scheduled_at_ms));
            }
            self.take_in(record, machine, now_ms, report, &mut unwritten);
        }
        for run in unread {
            report.errors.push(format!("{}: the record of {} could not be read: {}", run.automation_id, run.run_id, run.error));
            // A run can have been written before the clock was set back.
            if let Some(made) = made_ms(&run.run_id) {
                let newest = self.unread_made.entry(run.automation_id.clone()).or_insert(made);
                *newest = made.max(*newest);
            }
            // A damaged one is left as it is; one that could not be read is asked for again.
            if matches!(run.error, AutomationError::Io(_)) {
                self.unread.push((run.automation_id, run.run_id));
            }
        }
        for (id, last) in summaries {
            if let Some(times) = self.deferred.get_mut(&id) {
                times.retain(|time| *time > last);
            }
        }
        // A run can leave a stale queue entry if the process exits after saving its record but before
        // saving the updated queue, or while the queue cannot be written. An entry is known by its run id:
        // a run now at the same instant has another. One saved without an id is matched by its time; one
        // of a single project is matched in `admit_queue`.
        queue.retain(|pending| {
            pending.ending.is_some()
                || match pending.run_id.as_deref() {
                    Some(run_id) => !matches!(self.recorded(&pending.automation_id, run_id), Ok(true)),
                    None => pending.project_index.is_some() || !ran.contains(&(pending.automation_id.clone(), pending.scheduled_ms)),
                }
        });
        // An entry of a release that named a due run only when it started: an unread record may be its own.
        for pending in queue.iter_mut().filter(|pending| pending.run_id.is_none() && pending.ending.is_none()) {
            if self.unread_made.get(&pending.automation_id).is_some_and(|made| pending.first_ms <= *made) {
                let missed = RunRecord::missed(make_run_id(now_ms), pending.automation_id.as_str(), pending.scheduled_ms, now_ms, Some(self.settings.machine.clone()));
                *pending = ended(missed, now_ms);
            }
        }
        for pending in queue.iter().filter(|pending| !pending.manual) {
            self.seen.insert((pending.automation_id.clone(), pending.scheduled_ms));
        }
        self.queue = queue;
        // An end that the last process could not write is in the queue and says more than "interrupted".
        unwritten.retain(|new| !self.queue.iter().any(|old| old.ending.is_some() && old.run_id == new.run_id));
        self.queue.extend(unwritten);
        self.booted = true;
        Ok(())
    }

    /// What the history says about one run: an interrupted one is closed, and its time does not fire again.
    fn take_in(&mut self, mut record: RunRecord, machine: &dyn Machine, now_ms: i64, report: &mut TickReport, unwritten: &mut Vec<Pending>) {
        let id = record.automation_id.clone();
        let in_flight = matches!(record.state, RunState::Starting | RunState::Running | RunState::NeedsApproval);
        let ours = record.machine.as_deref().is_none_or(|name| crate::host::is_our_name(&self.store, &self.settings.machine, name));
        if in_flight && ours && !machine.run_alive(&record) {
            record.state = RunState::Failed;
            record.error = Some(REASON_INTERRUPTED.to_string());
            record.ended_at_ms = Some(now_ms);
            // Nobody knows the level the run ended under.
            record.report_eligible = false;
            if let Err(err) = self.store.save_run(&record) {
                report.errors.push(format!("{id}: {err}"));
                unwritten.push(ended(record.clone(), now_ms));
            }
            report.interrupted += 1;
        }
        let deferred = record.state == RunState::Skipped && record.skip_reason.as_deref() == Some(REASON_BENCHMARK);
        if deferred {
            self.deferred.entry(id.clone()).or_default().insert(record.scheduled_at_ms);
        } else {
            // A missed time written down in the future: the clock was ahead, and the time is still to come.
            if record.state != RunState::Missed || record.ended_at_ms.is_none_or(|written| written <= now_ms + CLOCK_STEP_TOLERANCE_MS) {
                self.seen.insert((id.clone(), record.scheduled_at_ms));
            }
            if let Some(set) = self.deferred.get_mut(&id) {
                set.remove(&record.scheduled_at_ms);
            }
        }
    }

    /// Asks again for the records that the first tick could not read.
    fn read_the_unread(&mut self, machine: &dyn Machine, now_ms: i64, report: &mut TickReport) {
        for (id, run_id) in std::mem::take(&mut self.unread) {
            match self.store.load_run(&id, &run_id) {
                Ok(record) => {
                    let mut unwritten = Vec::new();
                    self.take_in(record, machine, now_ms, report, &mut unwritten);
                    self.queue.extend(unwritten);
                }
                Err(AutomationError::Io(_)) => self.unread.push((id, run_id)),
                Err(_) => {}
            }
        }
    }

    /// The time of the last tick. Without a readable `scheduler.json` it is the newest time in the
    /// run records, so the times since then are still seen as missed.
    fn previous_tick(&self, now_ms: i64, report: &mut TickReport) -> i64 {
        if let Some(last) = self.last_tick_ms {
            return last;
        }
        match self.store.load_scheduler_state() {
            Ok(state) => state.last_tick_ms.unwrap_or(now_ms),
            Err(err) => {
                report.errors.push(format!("scheduler.json could not be read, so the run records tell the last tick: {err}"));
                let runs = self.store.list_runs(None, None).unwrap_or_default();
                runs.iter()
                    .flat_map(|run| [Some(run.scheduled_at_ms), run.started_at_ms, run.ended_at_ms])
                    .flatten()
                    .filter(|time| *time <= now_ms)
                    .max()
                    .unwrap_or(now_ms)
            }
        }
    }

    /// The clock was ahead at the last tick and was set back: nothing may wait for the wrong time to
    /// come round again. A time that ran or waits in the queue does not run twice; one that was only
    /// written down as missed was never due, and is due again when it really comes.
    fn clock_set_back(&mut self, prev_tick: i64, now_ms: i64, report: &mut TickReport) -> Result<()> {
        let ran = self.store.list_runs(None, None)?.into_iter().filter(|run| run.state != RunState::Missed);
        let queued = self.queue.iter().map(|pending| (pending.automation_id.clone(), pending.scheduled_ms));
        let kept: HashSet<(String, i64)> = ran.map(|run| (run.automation_id, run.scheduled_at_ms)).chain(queued).collect();
        self.seen.retain(|time| time.1 <= now_ms || kept.contains(time));
        report.errors.push(format!("the clock went back {} s since the last tick", (prev_tick - now_ms) / 1000));
        for armed in self.armed.values_mut() {
            *armed = (*armed).min(now_ms);
        }
        for pending in &mut self.queue {
            pending.first_ms = pending.first_ms.min(now_ms);
            pending.next_check_ms = pending.next_check_ms.min(now_ms);
        }
        Ok(())
    }

    /// One pass of the loop (§4.2): due runs since the last tick, admission and catch-up, starting
    /// the runs, `scheduler.json`.
    ///
    /// # Errors
    /// The store could not be read or written.
    pub fn tick(&mut self, machine: &mut dyn Machine, control: &Control, now_ms: i64) -> Result<TickReport> {
        let mut report = TickReport::default();
        machine.refresh();
        // Read before the runs a restart interrupted are closed with the time of now.
        let mut prev_tick = self.previous_tick(now_ms, &mut report);
        if !self.booted {
            self.boot(machine, now_ms, &mut report)?;
        } else {
            self.read_the_unread(machine, now_ms, &mut report);
        }
        if prev_tick > now_ms {
            self.clock_set_back(prev_tick, now_ms, &mut report)?;
            prev_tick = now_ms;
        }
        if let Some(timezone) = machine.local_timezone()
            && timezone != self.settings.timezone
        {
            // The new zone applies to future occurrences. Keep admitted keys and pending runs.
            self.settings.timezone = timezone;
            self.armed.clear();
            prev_tick = now_ms;
        }
        if machine.automations_disabled() {
            // The requirement is a hard off (§1 row 2): fire nothing and write no record (a
            // skipped one would feed the three-skips inbox item). Manual requests are dropped,
            // the queue is emptied, and the tick time moves on so that lifting the requirement
            // does not catch up the time spent off.
            drop(control.take_requested());
            self.forget_requests(&saved_requests(&self.store));
            // Only a run that ended before and whose record could not be written still waits for it.
            let (ending, dropped): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.queue).into_iter().partition(|pending| pending.ending.is_some());
            self.queue = ending;
            for pending in dropped {
                if pending.in_line
                    && let Some(run_id) = pending.run_id
                {
                    machine.leave(&run_id);
                }
            }
            self.armed.clear();
            self.deferred.clear();
            let saved = self.save_queue();
            let tick = prev_tick.max(now_ms);
            self.last_tick_ms = Some(tick);
            self.store.save_scheduler_state(&SchedulerState { last_tick_ms: Some(tick), next_due_ms: BTreeMap::new() })?;
            saved?;
            report.next_wake_ms = now_ms + MAX_SLEEP_MS;
            return Ok(report);
        }
        let loaded = self.store.list()?;
        let chat_heartbeats = ragon_automations::chat_heartbeats_enabled(self.store.codex_home());
        let by_id: HashMap<&str, &LoadedAutomation> = loaded.iter().map(|automation| (automation.id.as_str(), automation)).collect();

        // The saved requests are read on every tick; those already in the queue wait there.
        let mut requested = self.unrecorded_requests();
        let asked_here = control.take_requested();
        for manual in &asked_here {
            if !requested.iter().any(|saved| saved.run_id == manual.run_id) {
                requested.push(manual.clone());
            }
        }
        requested.retain(|run| !self.queue.iter().any(|pending| pending.run_id.as_deref() == Some(run.run_id.as_str())));
        report.taken = requested.iter().filter(|run| !asked_here.contains(run)).cloned().collect();
        for manual in requested {
            // Accepted by the API under this id while another is queued: the id still gets its record.
            let second = self.queue.iter().any(|pending| pending.manual && pending.ending.is_none() && pending.automation_id == manual.automation_id);
            let second_without_record = second && matches!(self.recorded(&manual.automation_id, &manual.run_id), Ok(false));
            let mut pending = Pending { run_id: Some(manual.run_id), manual: true, ..new_pending(&manual.automation_id, now_ms, now_ms) };
            // When the record's state is unknown, let admission hold this exact ID for a retry.
            if second_without_record {
                let written = match by_id.get(manual.automation_id.as_str()).copied() {
                    Some(automation) => self.record_skip(machine, automation, now_ms, now_ms, REASON_QUEUED, pending.run_id.clone(), &mut report),
                    None => {
                        self.queue.extend(self.drop_manual(machine, None, pending, now_ms, REASON_QUEUED, &mut report));
                        continue;
                    }
                };
                let Err(err) = written else { continue };
                report.errors.push(format!("{}: {err}", manual.automation_id));
                let mut record = self.skipped_manual(&pending, now_ms, REASON_QUEUED);
                record.report_eligible = !machine.airgapped(by_id.get(manual.automation_id.as_str()).and_then(|automation| automation.file.as_ref()));
                pending.ending = Some(Box::new(record));
            }
            self.queue.push(pending);
        }

        let mut next_due: BTreeMap<String, Option<i64>> = BTreeMap::new();
        let mut fresh: Vec<Pending> = Vec::new();
        // The first time that could not be written: the tick still runs the others, then fails.
        let mut unwritten = None;
        for automation in &loaded {
            // A file that parses but fails validation still has times: its runs are skipped with the reason.
            let Some(file) = automation.file.as_ref() else { continue };
            let foreign = automation.sidecar.node.as_deref().is_some_and(|node| node != self.settings.machine);
            if foreign {
                self.armed.remove(&automation.id);
                self.deferred.remove(&automation.id);
                continue;
            }
            if file.status != AutomationStatus::Active
                || (file.kind == AutomationKind::Heartbeat && !chat_heartbeats)
            {
                // Nothing is scheduled while paused, and resuming does not catch up.
                self.armed.remove(&automation.id);
                self.deferred.remove(&automation.id);
                next_due.insert(automation.id.clone(), None);
                continue;
            }
            let after = self.armed.get(&automation.id).copied().unwrap_or_else(|| prev_tick.max(file.created_at));
            let after = file.resumed_at.map_or(after, |resumed_at| after.max(resumed_at));
            let floor = (file.kind == AutomationKind::Heartbeat).then(|| {
                self.settings
                    .heartbeat_floor_minutes
                    .max(ragon_automations::DEFAULT_HEARTBEAT_FLOOR_MINUTES)
            });
            let anchor_ms = match resolve_anchor_ms(&automation.sidecar, &self.settings.timezone, file.created_at) {
                Ok(ms) => ms,
                Err(err) => {
                    report.errors.push(format!("{}: {err}", automation.id));
                    continue;
                }
            };
            match due_between(&file.rrule, &self.settings.timezone, anchor_ms, after, now_ms, floor) {
                Ok(due) => {
                    self.armed.insert(automation.id.clone(), after.max(now_ms));
                    let invalid = automation.validation_error.as_deref().filter(|_| !automation.is_valid());
                    let planned = match invalid {
                        Some(problem) => match due.iter().copied().filter(|time| !self.seen.contains(&(automation.id.clone(), *time))).max() {
                            Some(latest) => self.record_skip(machine, automation, latest, now_ms, &format!("invalid file: {problem}"), None, &mut report),
                            None => Ok(()),
                        },
                        None => self.plan(machine, automation, file, anchor_ms, due, now_ms, &mut fresh, &mut report),
                    };
                    if let Err(err) = planned {
                        // Its times stay due, and the other automations are still looked at.
                        self.armed.insert(automation.id.clone(), after);
                        unwritten.get_or_insert(err);
                    }
                    if invalid.is_some() {
                        continue;
                    }
                }
                Err(err) => report.errors.push(format!("{}: {err}", automation.id)),
            }
            // The deferred times stay until they are written, so a failure is tried again.
            if let Err(err) = self.catch_up_after_benchmark(machine, automation, file, anchor_ms, now_ms, &mut fresh, &mut report) {
                unwritten.get_or_insert(err);
            }
            let horizon = now_ms.max(after);
            let next = next_due_time(&file.rrule, &self.settings.timezone, anchor_ms, horizon, floor).ok().flatten();
            next_due.insert(automation.id.clone(), next);
        }
        // Night templates queue tasks for tonight's window, so they run ahead of `night-shift` when due together.
        fresh.sort_by_key(|pending| {
            by_id
                .get(pending.automation_id.as_str())
                .is_none_or(|a| !(a.sidecar.is_night() && a.sidecar.role == Some(NightRole::Template)))
        });
        self.queue.extend(fresh);
        let admitted = self.admit_queue(machine, &by_id, now_ms, chat_heartbeats, &mut report);
        let saved = self.save_queue();
        admitted?;
        // The tick time stays where it was, so that a restart still sees the unwritten times.
        if let Some(err) = unwritten {
            return Err(err);
        }
        // While the queue is not on disk, the tick time there stays too: a restart then finds the due times again.
        saved?;
        // Consumes the requests this tick gave a record.
        self.unrecorded_requests();

        let tick = prev_tick.max(now_ms);
        self.last_tick_ms = Some(tick);
        self.store.save_scheduler_state(&SchedulerState { last_tick_ms: Some(tick), next_due_ms: next_due.clone() })?;
        report.next_wake_ms = self.next_wake(&next_due, now_ms);
        Ok(report)
    }

    fn next_wake(&self, next_due: &BTreeMap<String, Option<i64>>, now_ms: i64) -> i64 {
        let mut wake = now_ms + MAX_SLEEP_MS;
        for due in next_due.values().flatten() {
            wake = wake.min(*due);
        }
        for pending in &self.queue {
            wake = wake.min(if pending.wait == Wait::Model { pending.next_check_ms } else { now_ms + 5_000 });
        }
        wake.max(now_ms + 1)
    }

    /// Splits the due times of one automation into the run to make and the times to record (§4.5).
    #[allow(clippy::too_many_arguments)]
    fn plan(
        &mut self,
        machine: &dyn Machine,
        automation: &LoadedAutomation,
        file: &AutomationFile,
        anchor_ms: i64,
        due: Vec<i64>,
        now_ms: i64,
        fresh: &mut Vec<Pending>,
        report: &mut TickReport,
    ) -> Result<()> {
        let due: Vec<i64> = due.into_iter().filter(|time| !self.seen.contains(&(automation.id.clone(), *time))).collect();
        // A time never fires twice: one that a record nobody can read may be of is written down instead.
        let unread_made = self.unread_made.get(&automation.id).copied().unwrap_or(i64::MIN);
        let (perhaps_run, due): (Vec<i64>, Vec<i64>) = due.into_iter().partition(|time| *time <= unread_made);
        self.record_missed_times(&automation.id, &perhaps_run, now_ms, report)?;
        let Some((&latest, older)) = due.split_last() else { return Ok(()) };
        let late = now_ms - latest > ON_TIME_GRACE_MS;

        if file.kind == AutomationKind::Heartbeat {
            // A heartbeat is never caught up: a late one is recorded and the next fires normally.
            if late {
                for &time in &due {
                    self.seen.insert((automation.id.clone(), time));
                }
                let reason = format!("{REASON_MISSED_WHILE_OFF} ({} due)", due.len());
                self.record_skip(machine, automation, latest, now_ms, &reason, None, report)?;
            } else {
                if let Some(&last_missed) = older.last() {
                    for &time in older {
                        self.seen.insert((automation.id.clone(), time));
                    }
                    let reason = format!("{REASON_MISSED_WHILE_OFF} ({} due)", older.len());
                    self.record_skip(machine, automation, last_missed, now_ms, &reason, None, report)?;
                }
                self.seen.insert((automation.id.clone(), latest));
                fresh.push(new_pending(&automation.id, latest, now_ms));
            }
            return Ok(());
        }

        self.record_missed_times(&automation.id, older, now_ms, report)?;
        let window_ms = self.catch_up_window_ms(automation, file, anchor_ms, latest);
        let catch_up_wanted = Self::catch_up_wanted(automation);
        if late && (!catch_up_wanted || now_ms - latest > window_ms) {
            self.record_missed(&automation.id, latest, now_ms, report)?;
            return Ok(());
        }
        if automation.sidecar.is_night()
            && automation.sidecar.role == Some(NightRole::Template)
            && let Some(last) = automation.sidecar.last_queued.as_deref()
            && local_date_iso(latest, &self.settings.timezone).ok().as_deref() == Some(last)
        {
            self.record_skip(machine, automation, latest, now_ms, &format!("{REASON_ALREADY_QUEUED_PREFIX}{last}"), None, report)?;
            return Ok(());
        }
        // AU-7: one run per automation waits for the gate; a later due time while it waits is missed.
        if self.queue.iter().any(|pending| !pending.manual && pending.wait == Wait::Gate && pending.automation_id == automation.id) {
            self.record_missed(&automation.id, latest, now_ms, report)?;
            return Ok(());
        }
        self.seen.insert((automation.id.clone(), latest));
        fresh.push(new_pending(&automation.id, latest, now_ms));
        Ok(())
    }

    /// Q4: once, unless the automation says never. The `night` kind follows Night Shift's rule (§4.8):
    /// a window missed while the machine was off is not run late.
    fn catch_up_wanted(automation: &LoadedAutomation) -> bool {
        !automation.sidecar.is_night() && automation.sidecar.effective_catch_up() == ragon_automations::CatchUpPolicy::Once
    }

    /// Less than `catch_up_hours` late, or one period if that is shorter (§4.5).
    fn catch_up_window_ms(&self, automation: &LoadedAutomation, file: &AutomationFile, anchor_ms: i64, due_ms: i64) -> i64 {
        let hours_ms = i64::from(automation.sidecar.effective_catch_up_hours()) * 3_600_000;
        match next_due_time(&file.rrule, &self.settings.timezone, anchor_ms, due_ms, None) {
            Ok(Some(next)) if next > due_ms => hours_ms.min(next - due_ms),
            _ => hours_ms,
        }
    }

    /// A time skipped for a benchmark is caught up once the benchmark is over, under the off rule.
    #[allow(clippy::too_many_arguments)]
    fn catch_up_after_benchmark(
        &mut self,
        machine: &dyn Machine,
        automation: &LoadedAutomation,
        file: &AutomationFile,
        anchor_ms: i64,
        now_ms: i64,
        fresh: &mut Vec<Pending>,
        report: &mut TickReport,
    ) -> Result<()> {
        let Some(times) = self.deferred.get(&automation.id).cloned() else { return Ok(()) };
        if times.is_empty() || machine.benchmark().is_some() || file.kind == AutomationKind::Heartbeat {
            return Ok(());
        }
        let Some(&latest) = times.iter().next_back() else { return Ok(()) };
        let window = self.catch_up_window_ms(automation, file, anchor_ms, latest);
        let wanted = Self::catch_up_wanted(automation);
        let older: Vec<i64> = times.iter().copied().filter(|time| *time != latest).collect();
        self.record_missed_times(&automation.id, &older, now_ms, report)?;
        if !wanted || now_ms - latest > window {
            self.record_missed(&automation.id, latest, now_ms, report)?;
        } else {
            self.seen.insert((automation.id.clone(), latest));
            fresh.push(new_pending(&automation.id, latest, now_ms));
        }
        if let Some(set) = self.deferred.get_mut(&automation.id) {
            set.clear();
        }
        Ok(())
    }

    /// The tick uses a snapshot. Deletion may win before we store one of its records.
    fn save_tick_record(&self, record: &RunRecord) -> Result<bool> {
        match self.store.save_run(record) {
            Ok(()) => Ok(true),
            Err(AutomationError::NotFound(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// One record for each of the newest [`MAX_MISSED_RECORDS`] times and one for all before them.
    fn record_missed_times(&mut self, id: &str, times: &[i64], now_ms: i64, report: &mut TickReport) -> Result<()> {
        let (earlier, newest) = times.split_at(times.len().saturating_sub(MAX_MISSED_RECORDS));
        if let Some(&last) = earlier.last() {
            let mut record = RunRecord::missed(make_run_id(now_ms), id, last, now_ms, Some(self.settings.machine.clone()));
            record.error = Some(format!("{} {MISSED_SUMMARY}", earlier.len()));
            if !self.save_tick_record(&record)? {
                return Ok(());
            }
            self.seen.extend(earlier.iter().map(|time| (id.to_string(), *time)));
            report.missed += earlier.len();
        }
        for time in newest {
            self.record_missed(id, *time, now_ms, report)?;
        }
        Ok(())
    }

    fn record_missed(&mut self, id: &str, scheduled_ms: i64, now_ms: i64, report: &mut TickReport) -> Result<()> {
        let record = RunRecord::missed(make_run_id(now_ms), id, scheduled_ms, now_ms, Some(self.settings.machine.clone()));
        if self.save_tick_record(&record)? {
            self.seen.insert((id.to_string(), scheduled_ms));
            report.missed += 1;
        }
        Ok(())
    }

    /// Saves a finished result. A messenger may get it only when `/airgapped` was off as it was written.
    fn save_result(&self, machine: &dyn Machine, file: Option<&AutomationFile>, record: &mut RunRecord) -> Result<()> {
        record.report_eligible = !machine.airgapped(file);
        self.store.save_run(record)
    }

    /// A "run now" the API accepted that cannot run any more still gets its record. When that cannot be
    /// written the request comes back, ended: it waits in the queue for its record and is not run.
    fn drop_manual(&self, machine: &dyn Machine, automation: Option<&LoadedAutomation>, mut pending: Pending, now_ms: i64, reason: &str, report: &mut TickReport) -> Option<Pending> {
        if !pending.manual {
            return None;
        }
        let mut record = self.skipped_manual(&pending, now_ms, reason);
        match self.save_result(machine, automation.and_then(|automation| automation.file.as_ref()), &mut record) {
            Ok(()) => {
                report.skipped.push((pending.automation_id, reason.to_string()));
                None
            }
            Err(err) if self.in_the_trash(&pending.automation_id) => {
                report.errors.push(format!("{}: run now ended ({reason}) without a record: {err}", pending.automation_id));
                None
            }
            Err(err) => {
                report.errors.push(format!("{}: run now ended ({reason}); its record is written later: {err}", pending.automation_id));
                pending.in_line = false;
                pending.ending = Some(Box::new(record));
                Some(pending)
            }
        }
    }

    /// An automation moved to the trash took its records along; the store writes none for it any more.
    fn in_the_trash(&self, id: &str) -> bool {
        [self.store.automation_dir(id), self.store.sidecar_dir(id)].iter().all(|dir| matches!(dir.try_exists(), Ok(false)))
    }

    fn skipped_manual(&self, pending: &Pending, now_ms: i64, reason: &str) -> RunRecord {
        let run_id = pending.run_id.clone().unwrap_or_else(|| make_run_id(now_ms));
        RunRecord::skipped(run_id, pending.automation_id.as_str(), pending.scheduled_ms, now_ms, Some(self.settings.machine.clone()), reason)
    }

    /// Writes a skipped record (archived) and, on the third skip in a row, raises one inbox item.
    fn record_skip(&mut self, machine: &dyn Machine, automation: &LoadedAutomation, scheduled_ms: i64, now_ms: i64, reason: &str, run_id: Option<String>, report: &mut TickReport) -> Result<()> {
        let id = automation.id.as_str();
        let mut record = RunRecord::skipped(run_id.unwrap_or_else(|| make_run_id(now_ms)), id, scheduled_ms, now_ms, Some(self.settings.machine.clone()), reason);
        let deferred = reason == REASON_BENCHMARK && automation.file.as_ref().is_some_and(|file| file.kind == AutomationKind::Cron);
        if self.is_third_skip(id, &record) {
            record.archived = false;
            record.error = Some(format!("skipped {SKIP_STREAK} times in a row; the last reason: {reason}"));
        }
        record.report_eligible = !machine.airgapped(automation.file.as_ref());
        if !self.save_tick_record(&record)? {
            return Ok(());
        }
        if deferred {
            self.deferred.entry(id.to_string()).or_default().insert(scheduled_ms);
        } else {
            self.seen.insert((id.to_string(), scheduled_ms));
        }
        report.skipped.push((id.to_string(), reason.to_string()));
        Ok(())
    }

    /// Writes the inbox note of a run that waits, for the benchmark gate (AU-7) or for a session; not a run.
    fn note_wait(&self, machine: &dyn Machine, automation: &LoadedAutomation, scheduled_ms: i64, now_ms: i64, text: &str) -> Result<bool> {
        let mut note = RunRecord::skipped(make_run_id(now_ms), automation.id.as_str(), scheduled_ms, now_ms, Some(self.settings.machine.clone()), text);
        note.archived = false;
        note.report_eligible = !machine.airgapped(automation.file.as_ref());
        self.save_tick_record(&note)
    }

    /// Whether skipped records, one less than [`SKIP_STREAK`], directly precede `record` in the automation's history.
    /// A record that cannot be read was a skip or it ended the skips: the answer is yes when either makes
    /// `record` the third.
    fn is_third_skip(&self, id: &str, record: &RunRecord) -> bool {
        if record.skip_reason.as_deref().is_some_and(not_a_skip) {
            return false;
        }
        let Ok((mut history, unread)) = self.store.list_runs_and_unread(Some(id)) else { return false };
        history.retain(|other| {
            other.run_id != record.run_id
                && other.scheduled_at_ms <= record.scheduled_at_ms
                && !other.skip_reason.as_deref().is_some_and(not_a_skip)
        });
        // `None` is the state of an unread one; its id tells its time.
        let unread = unread.iter().filter(|run| run.run_id != record.run_id).map(|run| (made_ms(&run.run_id).unwrap_or(i64::MAX), run.run_id.as_str(), None));
        let mut history: Vec<_> = history.iter().map(|run| (run.scheduled_at_ms, run.run_id.as_str(), Some(run.state))).chain(unread).collect();
        history.sort_by_key(|(time, run_id, _)| (*time, *run_id));
        let skips: Vec<_> = history.iter().rev().map(|(_, _, state)| *state).take_while(|state| matches!(state, None | Some(RunState::Skipped))).collect();
        skips.len() == SKIP_STREAK - 1 || skips.get(SKIP_STREAK - 1) == Some(&None)
    }

    fn decide(&self, machine: &dyn Machine, automation: &LoadedAutomation, file: &AutomationFile, pending: &Pending, now_ms: i64) -> Decision {
        let heartbeat = file.kind == AutomationKind::Heartbeat;
        let night_template = automation.sidecar.is_night() && automation.sidecar.role == Some(NightRole::Template);
        let project_problem = if let Some(index) = pending.project_index {
            match file.cwds.get(index) {
                Some(cwd) => {
                    let mut project = file.clone();
                    project.cwds = vec![cwd.clone()];
                    machine.project_problem(&project)
                }
                None => Some(format!("project number {index} is no longer configured")),
            }
        } else {
            machine.project_problem(file)
        };
        if let Some(problem) = project_problem {
            return Decision::Skip(problem);
        }
        if let Some(reason) = machine.launch_blocker(file, &automation.sidecar) {
            return Decision::Skip(reason);
        }
        if heartbeat
            && (machine.automation_running(&automation.id)
                || file
                    .target_thread_id
                    .as_deref()
                    .is_some_and(|tid| machine.thread_running(tid)))
        {
            return Decision::Skip(REASON_STILL_RUNNING.to_string());
        }
        if heartbeat
            && file
                .target_thread_id
                .as_deref()
                .is_some_and(|tid| machine.thread_mid_turn(tid))
        {
            return Decision::Skip(REASON_THREAD_MID_TURN.to_string());
        }
        // "Run now" of a night template only queues a task, so it goes on.
        if machine.benchmark().is_some() && !(pending.manual && night_template) {
            if pending.manual {
                return Decision::Skip(REASON_BENCHMARK_MANUAL.to_string());
            }
            // AU-7: a standalone run waits for the gate and runs after it opens; a heartbeat is
            // stale by then and the night kind is not run late, so those still skip.
            if heartbeat || automation.sidecar.is_night() {
                return Decision::Skip(REASON_BENCHMARK.to_string());
            }
            return Decision::Wait(Wait::Gate);
        }
        // A Night Shift template only queues a task into `night/tasks/`; it runs no model turn and
        // completes synchronously before `night-shift` claims the night runner slot (§4.8).
        if night_template {
            return Decision::Start;
        }
        let model_due = pending.wait != Wait::Model || now_ms >= pending.next_check_ms;
        if model_due && !machine.model_up() {
            if heartbeat || now_ms - pending.first_ms >= MODEL_WINDOW_MS {
                return Decision::Skip(machine.model_down_reason());
            }
            return Decision::Wait(Wait::Model);
        }
        if !model_due {
            return Decision::Wait(Wait::Model);
        }
        let night = automation.sidecar.is_night();
        if !heartbeat && !night && machine.automation_running(&automation.id) {
            return match self.no_room(file, pending, now_ms, None) {
                Decision::Wait(_) => Decision::Wait(Wait::Automation),
                decision => decision,
            };
        }
        // AU-3: the node's session pool minus the sessions kept for people. The result may be zero
        // (the runs wait until the pool grows), and so it is while the engine does not answer.
        let (cap, shut) = if night {
            (1, None)
        } else {
            match machine.session_pool() {
                SessionPool::Known(pool) if pool > PEOPLE_SESSIONS => (pool - PEOPLE_SESSIONS, None),
                SessionPool::Known(_) => (0, Some(REASON_POOL_SMALL)),
                SessionPool::NotReported | SessionPool::MayNotAsk => (self.settings.max_parallel.clamp(1, 2), None),
                SessionPool::Unanswered => (0, Some(REASON_POOL_UNANSWERED)),
            }
        };
        if machine.running(night) >= cap {
            return match (self.no_room(file, pending, now_ms, shut), shut) {
                (Decision::Wait(_), Some(reason)) => Decision::NoSession(if reason == REASON_POOL_SMALL { NOTE_POOL_SMALL } else { NOTE_POOL_UNANSWERED }),
                (decision, _) => decision,
            };
        }
        Decision::Start
    }

    /// A run without room keeps waiting; a heartbeat, and a run that waited too long, is skipped.
    fn no_room(&self, file: &AutomationFile, pending: &Pending, now_ms: i64, unanswered: Option<&str>) -> Decision {
        if file.kind == AutomationKind::Heartbeat || now_ms - pending.first_ms >= SLOT_WAIT_MS {
            return Decision::Skip(unanswered.unwrap_or(REASON_BUSY).to_string());
        }
        Decision::Wait(Wait::Slot)
    }

    /// Asks for the place of a run that is otherwise free to start. Night Shift has its own lanes.
    fn ask_for_place(&self, machine: &mut dyn Machine, automation: &LoadedAutomation, file: &AutomationFile, pending: &mut Pending, now_ms: i64) -> Decision {
        if automation.sidecar.is_night() {
            return Decision::Start;
        }
        if !pending.in_line || now_ms >= pending.next_check_ms {
            let run_id = pending.run_id.get_or_insert_with(|| make_run_id(now_ms)).clone();
            pending.in_line = true;
            pending.next_check_ms = now_ms + PLACE_RETRY_MS;
            pending.unanswered = match machine.place(&run_id) {
                Place::Start => return Decision::Start,
                Place::Wait => None,
                Place::Unknown(reason) => Some(reason),
            };
        }
        self.no_room(file, pending, now_ms, pending.unanswered.as_deref())
    }

    /// Runs the queue in FIFO order: each entry starts, keeps waiting or is skipped.
    fn admit_queue(&mut self, machine: &mut dyn Machine, by_id: &HashMap<&str, &LoadedAutomation>, now_ms: i64, chat_heartbeats: bool, report: &mut TickReport) -> Result<()> {
        // Save the child IDs before admitting any project, so a restart can resume the
        // remaining projects without starting a project whose record already exists.
        let project_count = |id: &str| {
            by_id.get(id)
                .filter(|automation| !automation.sidecar.is_night())
                .and_then(|automation| automation.file.as_ref())
                .filter(|file| file.kind == AutomationKind::Cron)
                .map_or(0, |file| file.cwds.len())
        };
        let mut expanded = false;
        self.queue = std::mem::take(&mut self.queue).into_iter().flat_map(|pending| {
            let count = project_count(&pending.automation_id);
            if pending.ending.is_some()
                || pending.project_index.is_some()
                || count < 2
                || pending.run_id.as_deref().is_some_and(|run_id|
                    !matches!(self.recorded(&pending.automation_id, run_id), Ok(false)))
            {
                return vec![pending];
            }
            expanded = true;
            (0..count).map(|index| {
                let mut project = if index == 0 {
                    pending.clone()
                } else {
                    let mut project = new_pending(&pending.automation_id, pending.scheduled_ms, now_ms);
                    project.manual = pending.manual;
                    project
                };
                project.project_index = Some(index);
                project.run_id.get_or_insert_with(|| make_run_id(now_ms));
                project
            }).collect()
        }).collect();
        if expanded || (self.queue_unsaved && self.queue.iter().any(|pending| pending.project_index.is_some())) {
            self.save_queue()?;
        }
        let queue = std::mem::take(&mut self.queue);
        let mut in_line: BTreeSet<String> = queue.iter().filter(|pending| pending.in_line).filter_map(|pending| pending.run_id.clone()).collect();
        let mut keep: Vec<Pending> = Vec::new();
        let mut failed = None;
        let mut queue = queue.into_iter();
        while let Some(mut pending) = queue.next() {
            // Only the record is still to be written: nothing is decided or started again.
            if let Some(record) = &mut pending.ending {
                // `/airgapped` on, at the end or now, keeps the result on this machine.
                let file = by_id.get(record.automation_id.as_str()).and_then(|automation| automation.file.as_ref());
                record.report_eligible &= !machine.airgapped(file);
                match self.store.save_run(record) {
                    Ok(()) if record.state == RunState::Skipped => {
                        report.skipped.push((record.automation_id.clone(), record.skip_reason.clone().unwrap_or_default()));
                    }
                    // An automation that is gone takes no record.
                    Ok(()) | Err(AutomationError::NotFound(_)) => {}
                    Err(err) => {
                        report.errors.push(format!("{}: {err}", record.automation_id));
                        if !self.in_the_trash(&pending.automation_id) {
                            keep.push(pending);
                        }
                    }
                }
                continue;
            }
            if let Some(run_id) = &pending.run_id {
                match self.recorded(&pending.automation_id, run_id) {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(err) => {
                        report.errors.push(format!("{}: could not check the record of {run_id}: {err}", pending.automation_id));
                        pending.next_check_ms = pending.next_check_ms.max(now_ms + MAX_SLEEP_MS);
                        keep.push(pending);
                        continue;
                    }
                }
            }
            // If the metadata check just recovered, expand and save the projects on the next tick.
            if pending.project_index.is_none() && project_count(&pending.automation_id) > 1 {
                keep.push(pending);
                continue;
            }
            let Some(automation) = by_id.get(pending.automation_id.as_str()).copied() else {
                keep.extend(self.drop_manual(machine, None, pending, now_ms, REASON_DELETED, report));
                continue;
            };
            if automation.sidecar.node.as_deref().is_some_and(|node| node != self.settings.machine) {
                keep.extend(self.drop_manual(machine, Some(automation), pending, now_ms, REASON_OTHER_MACHINE, report));
                continue;
            }
            let Some(file) = automation.file.as_ref().filter(|_| automation.is_valid()) else {
                let problem = automation.validation_error.as_deref().unwrap_or("it could not be read");
                keep.extend(self.drop_manual(machine, Some(automation), pending, now_ms, &format!("invalid file: {problem}"), report));
                continue;
            };
            if !pending.manual && file.status != AutomationStatus::Active {
                continue;
            }
            if file.kind == AutomationKind::Heartbeat && !chat_heartbeats {
                if pending.manual
                    && let Err(err) = self.record_skip(machine, automation, pending.scheduled_ms, now_ms,
                        "chat heartbeats are disabled", pending.run_id.clone(), report)
                {
                    failed = Some(err);
                    keep.push(pending);
                    break;
                }
                continue;
            }
            if pending.project_index.is_some_and(|index| index > 0)
                && (machine.automation_running(&pending.automation_id)
                    || keep.iter().any(|earlier| earlier.automation_id == pending.automation_id
                        && earlier.scheduled_ms == pending.scheduled_ms && earlier.manual == pending.manual))
            {
                // A project's slot/model timeout starts when it can run, not while its
                // predecessor is running or still waiting for admission.
                pending.first_ms = now_ms;
                pending.behind = true;
                keep.push(pending);
                continue;
            }
            if std::mem::take(&mut pending.behind) {
                pending.first_ms = now_ms;
            }
            if pending.wait == Wait::Gate && machine.benchmark().is_none() {
                // The gate opened: the slot wait starts now, not when the run was first queued.
                pending.first_ms = now_ms;
                pending.wait = Wait::Slot;
            }
            let mut decision = self.decide(machine, automation, file, &pending, now_ms);
            // The resource being free again does not revive a wait that has run out: no tick may
            // have seen it expire (the machine slept).
            if matches!(decision, Decision::Start)
                && let Some(reason) = overdue(machine, &pending, now_ms)
            {
                decision = Decision::Skip(reason);
            }
            if matches!(decision, Decision::Start) {
                decision = self.ask_for_place(machine, automation, file, &mut pending, now_ms);
                in_line.extend(pending.run_id.clone().filter(|_| pending.in_line));
            }
            let written = match decision {
                Decision::Start => self.start(machine, automation, file, &pending, now_ms, &mut keep, report).map(|runs| {
                    if runs && let Some(run_id) = &pending.run_id {
                        in_line.remove(run_id);
                    }
                }),
                Decision::Wait(wait) => {
                    if matches!(wait, Wait::Gate | Wait::Automation) {
                        pending.in_line = false;
                    }
                    if wait == Wait::Model && (pending.wait != Wait::Model || now_ms >= pending.next_check_ms) {
                        pending.next_check_ms = now_ms + MODEL_RETRY_MS;
                    }
                    pending.wait = wait;
                    let mut noted = Ok(true);
                    if wait == Wait::Gate && !pending.gate_noted {
                        noted = self.note_wait(machine, automation, pending.scheduled_ms, now_ms, NOTE_GATE_WAIT);
                        pending.gate_noted = matches!(noted, Ok(true));
                    }
                    match noted {
                        Ok(true) => { keep.push(pending); continue; }
                        Ok(false) => continue,
                        Err(error) => Err(error),
                    }
                }
                Decision::NoSession(note) => {
                    pending.wait = Wait::Slot;
                    let mut noted = Ok(true);
                    if !pending.pool_noted && now_ms - pending.first_ms >= POOL_NOTE_MS {
                        // The next due times wait for the same reason: one note until it is archived.
                        noted = self.store.list_runs(Some(&automation.id), None).and_then(|told| {
                            if told.iter().any(|run| !run.archived && run.skip_reason.as_deref() == Some(note)) {
                                return Ok(true);
                            }
                            self.note_wait(machine, automation, pending.scheduled_ms, now_ms, note)
                        });
                        pending.pool_noted = matches!(noted, Ok(true));
                    }
                    match noted {
                        Ok(true) => { keep.push(pending); continue; }
                        Ok(false) => continue,
                        Err(error) => Err(error),
                    }
                }
                Decision::Skip(reason) => {
                    self.seen.remove(&(pending.automation_id.clone(), pending.scheduled_ms));
                    self.record_skip(machine, automation, pending.scheduled_ms, now_ms, &reason, pending.run_id.clone(), report)
                }
            };
            if let Err(err) = written {
                // This run and those behind it wait for the next tick.
                failed = Some(err);
                // It gives its place back, so that the next tick asks for one at once.
                pending.in_line = false;
                keep.push(pending);
                break;
            }
        }
        keep.extend(queue);
        // Skipped, paused, deleted, or never started: its turn goes to the next run.
        for run_id in in_line {
            if !keep.iter().any(|pending| pending.in_line && pending.run_id.as_deref() == Some(run_id.as_str())) {
                machine.leave(&run_id);
            }
        }
        self.queue = keep;
        failed.map_or(Ok(()), Err)
    }

    /// Whether the run started; a failed start is on its record. An error means nothing was started.
    #[allow(clippy::too_many_arguments)]
    fn start(&mut self, machine: &mut dyn Machine, automation: &LoadedAutomation, file: &AutomationFile, pending: &Pending, now_ms: i64, unwritten: &mut Vec<Pending>, report: &mut TickReport) -> Result<bool> {
        let run_id = pending.run_id.clone().unwrap_or_else(|| make_run_id(now_ms));
        let mut record = RunRecord::starting(run_id.clone(), automation.id.clone(), pending.scheduled_ms, now_ms, Some(self.settings.machine.clone()));
        if !self.save_tick_record(&record)? {
            return Ok(false);
        }
        self.seen.insert((automation.id.clone(), pending.scheduled_ms));
        let started = machine.start_project(file, &automation.sidecar, &record, pending.project_index.unwrap_or(0));
        let runs = started.is_ok();
        if let Err(reason) = started {
            record.state = RunState::Failed;
            record.findings = true;
            record.archived = false;
            record.error = Some(reason);
            record.ended_at_ms = Some(now_ms);
            // Nothing runs and the attempt is made: only its end may still have to be written.
            if let Err(err) = self.save_result(machine, Some(file), &mut record) {
                report.errors.push(format!("{}: {err}", automation.id));
                unwritten.push(ended(record, now_ms));
            }
        }
        report.started.push(run_id);
        Ok(runs)
    }
}

/// Why a run that waited past the limit of what it waited for is skipped, or `None` within it.
fn overdue(machine: &dyn Machine, pending: &Pending, now_ms: i64) -> Option<String> {
    let waited = now_ms - pending.first_ms;
    match pending.wait {
        Wait::Model => (waited >= MODEL_WINDOW_MS).then(|| machine.model_down_reason()),
        Wait::Slot | Wait::Automation => {
            (waited >= SLOT_WAIT_MS).then(|| pending.unanswered.clone().unwrap_or_else(|| REASON_BUSY.to_string()))
        }
        Wait::Gate => None,
    }
}

/// Whether the reason of a skipped record is a note, not a run that was due and skipped.
fn not_a_skip(reason: &str) -> bool {
    reason.starts_with(REASON_ALREADY_QUEUED_PREFIX) || [NOTE_GATE_WAIT, NOTE_POOL_UNANSWERED, NOTE_POOL_SMALL].contains(&reason)
}

/// The time in an id of `make_run_id`, when the ID carries a timestamp.
fn made_ms(run_id: &str) -> Option<i64> {
    run_id.strip_prefix("run-")?.split('-').next()?.parse().ok()
}

/// A run that has ended and whose record could not be written.
fn ended(record: RunRecord, now_ms: i64) -> Pending {
    let pending = new_pending(&record.automation_id, record.scheduled_at_ms, now_ms);
    Pending { run_id: Some(record.run_id.clone()), ending: Some(Box::new(record)), ..pending }
}

/// The run gets its id here, so that the queue on disk names the record of every run started from it.
fn new_pending(id: &str, scheduled_ms: i64, now_ms: i64) -> Pending {
    Pending { automation_id: id.to_string(), project_index: None, scheduled_ms, first_ms: now_ms, next_check_ms: now_ms, wait: Wait::Slot, run_id: Some(make_run_id(now_ms)), manual: false, gate_noted: false, pool_noted: false, in_line: false, unanswered: None, behind: false, ending: None }
}
