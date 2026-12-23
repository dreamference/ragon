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
    AutomationFile, AutomationKind, AutomationStatus, AutomationStore, LoadedAutomation, NightRole, Placement, Result, RunRecord, RunState, SchedulerState,
    Sidecar, due_between, local_date_iso, make_run_id, next_due_time, resolve_anchor_ms,
};
use serde::{Deserialize, Serialize};

/// A queued standalone run waits this long for a free slot, then is skipped with "node busy" (§4.5).
pub const SLOT_WAIT_MS: i64 = 30 * 60_000;
/// A run is retried this often while the model server is down (§4.5).
pub const MODEL_RETRY_MS: i64 = 5 * 60_000;
/// ... for this long, then skipped with "model down".
pub const MODEL_WINDOW_MS: i64 = 30 * 60_000;
/// A due time this far behind the clock is a catch-up, not an on-time firing.
pub const ON_TIME_GRACE_MS: i64 = 2 * 60_000;
/// The longest the loop sleeps (edits are noticed by the next tick when nothing wakes it).
pub const MAX_SLEEP_MS: i64 = 10_000;
/// Skips in a row that raise one inbox item (§4.5).
pub const SKIP_STREAK: usize = 3;

pub const REASON_BENCHMARK: &str = "benchmark running";
pub const REASON_BUSY: &str = "node busy";
pub const REASON_MODEL_DOWN: &str = "model down";
pub const REASON_STILL_RUNNING: &str = "the previous run is still running";
pub const REASON_MISSED_WHILE_OFF: &str = "the machine or the scheduler was off at the due time";
pub const REASON_INTERRUPTED: &str = "interrupted";
pub const REASON_ALREADY_QUEUED_PREFIX: &str = "already queued on ";
pub const REASON_PRIMARY_DOWN: &str = "the primary could not be reached to place the run";
pub const REASON_COMPUTER_OFF: &str = "the computer was asleep or off at the due time";
pub const REASON_PLACED_PREFIX: &str = "placed on ";
/// A run is asked of the primary this often while it cannot be reached.
pub const PLACE_RETRY_MS: i64 = 60_000;

/// What the primary decided for a node-placed run (AU-1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaceOutcome {
    /// This machine runs it (standalone, or the primary chose this node).
    Local,
    /// The primary handed the run to this node; nothing more to do here.
    Placed(String),
    /// No node can take it (for instance none holds the repository): skipped with this reason.
    Refused(String),
    /// The primary could not be reached: the run waits, then is skipped. It never runs unchecked.
    Unreachable,
}

/// What the scheduler needs to know about this machine, and the way to start a run.
pub trait Machine {
    /// Called at the start of every tick: forget the runs that ended.
    fn refresh(&mut self) {}
    /// Runs holding a slot now: of the `night` kind when `night`, else `cron` and `heartbeat`.
    /// It counts every run [`Machine::start`] was asked for and that has not ended.
    fn running(&self, night: bool) -> usize;
    /// Whether this automation has a run in flight (a heartbeat never runs twice at once).
    fn automation_running(&self, automation_id: &str) -> bool;
    /// Why a benchmark or a GPU window holds the machine, or `None`.
    fn benchmark(&self) -> Option<String>;
    /// Whether the model server answers its health check.
    fn model_up(&self) -> bool;
    /// Why the automation's project cannot be used (missing, not a directory), or `None`.
    fn project_problem(&self, file: &AutomationFile) -> Option<String>;
    /// Why the run must not start for a reason the runner knows (`/airgapped on` and full access,
    /// Q12), or `None`. The default knows none.
    fn launch_blocker(&self, _file: &AutomationFile, _sidecar: &Sidecar) -> Option<String> {
        None
    }
    /// Whether a run recorded in flight still has a live process (after a restart).
    fn run_alive(&self, _record: &RunRecord) -> bool {
        false
    }
    /// Whether the answer to "node or own computer" decides where a run goes (`[features]
    /// automations_wave2`). While it is off, every run stays with the machine that owns it.
    fn placement_on(&self) -> bool {
        true
    }
    /// Where a node-placed run goes. The default fails closed: a machine that has no way to ask the
    /// primary answers `Unreachable`, never `Local`. A machine with a primary overrides this and
    /// asks it; it must never answer `Local` unless the primary said so.
    fn place(&self, _file: &AutomationFile, _sidecar: &Sidecar, _run_id: &str) -> PlaceOutcome {
        PlaceOutcome::Unreachable
    }
    /// Starts the run whose record is already written in state `starting`.
    ///
    /// # Errors
    /// The reason the runner could not be started.
    fn start(&mut self, file: &AutomationFile, sidecar: &Sidecar, record: &RunRecord) -> std::result::Result<(), String>;
}

/// The scheduler's settings.
#[derive(Clone, Debug)]
pub struct Settings {
    /// This machine's name; the sidecar's `node` of every automation it owns (§4.3).
    pub machine: String,
    /// The IANA zone the schedule's local times are in.
    pub timezone: String,
    /// `[automations] max_parallel`: runs at once of the `cron` and `heartbeat` kinds (1-2).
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
}

/// A "run now" asked through the API, taken up by the next tick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManualRun {
    pub automation_id: String,
    pub run_id: String,
}

/// Requests from outside the loop (the API's `run`).
#[derive(Default)]
pub struct Control {
    /// A slot is reserved first and becomes visible to the loop only once it is committed.
    manual: Mutex<Vec<(ManualRun, bool)>>,
}

impl Control {
    /// Asks for a run of the automation outside its schedule, under the run id the caller names.
    /// Returns `false` when a run of this automation is already waiting to be taken up.
    pub fn request_run(&self, automation_id: &str, run_id: &str) -> bool {
        self.reserve_run(automation_id, run_id) && self.commit_run(automation_id, run_id)
    }

    /// Holds the one queue slot of the automation without letting the loop see it yet. `false`
    /// when a run of this automation already holds or waits for the slot.
    pub fn reserve_run(&self, automation_id: &str, run_id: &str) -> bool {
        let Ok(mut manual) = self.manual.lock() else { return false };
        if manual.len() >= 256 || manual.iter().any(|(queued, _)| queued.automation_id == automation_id) {
            return false;
        }
        manual.push((ManualRun { automation_id: automation_id.to_string(), run_id: run_id.to_string() }, false));
        true
    }

    /// Lets the loop take up a reserved run. `false` when this run holds no reservation.
    pub fn commit_run(&self, automation_id: &str, run_id: &str) -> bool {
        let Ok(mut manual) = self.manual.lock() else { return false };
        match manual.iter_mut().find(|(queued, _)| queued.automation_id == automation_id && queued.run_id == run_id) {
            Some(entry) => {
                entry.1 = true;
                true
            }
            None => false,
        }
    }

    /// Gives a reserved (or committed, not yet taken) slot back.
    pub fn release_run(&self, automation_id: &str, run_id: &str) {
        if let Ok(mut manual) = self.manual.lock() {
            manual.retain(|(queued, _)| !(queued.automation_id == automation_id && queued.run_id == run_id));
        }
    }

    /// Keep the slot invisible until the previous definition is restored. On a storage failure
    /// retain it so a second handoff cannot use a partially restored definition.
    pub fn rollback_run<E>(&self, id: &str, run: &str, restore: impl FnOnce() -> std::result::Result<(), E>) -> std::result::Result<(), E> {
        restore()?;
        self.release_run(id, run);
        Ok(())
    }

    /// Takes the committed manual runs awaiting the scheduler's next tick.
    pub fn take_requested(&self) -> Vec<ManualRun> {
        let Ok(mut manual) = self.manual.lock() else { return Vec::new() };
        let (ready, held): (Vec<_>, Vec<_>) = std::mem::take(&mut *manual).into_iter().partition(|(_, ready)| *ready);
        *manual = held;
        ready.into_iter().map(|(run, _)| run).collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Wait {
    Slot,
    Model,
    Primary,
}

/// A run that passed its due time and is not yet started: the FIFO queue of §4.5.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Pending {
    automation_id: String,
    scheduled_ms: i64,
    first_ms: i64,
    next_check_ms: i64,
    wait: Wait,
    #[serde(default)]
    run_id: Option<String>,
    #[serde(default)]
    manual: bool,
}

enum Decision {
    Start,
    Wait(Wait),
    Skip(String),
}

/// What one tick did, for the tests and the loop.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TickReport {
    pub started: Vec<String>,
    /// `(automation id, reason)` of every skip written.
    pub skipped: Vec<(String, String)>,
    /// `(run id, node)` of every run the primary handed to another node.
    pub placed: Vec<(String, String)>,
    /// Missed times recorded.
    pub missed: usize,
    /// Runs recorded `failed` because a restart interrupted them.
    pub interrupted: usize,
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
}

impl Scheduler {
    pub fn new(store: AutomationStore, settings: Settings) -> Self {
        Self { store, settings, booted: false, last_tick_ms: None, armed: HashMap::new(), queue: Vec::new(), seen: HashSet::new(), deferred: BTreeMap::new() }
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

    fn save_queue(&self) {
        let path = self.queue_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(text) = serde_json::to_string(&self.queue) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    /// First tick after a start: loads the history, the queue, and marks the runs a restart
    /// interrupted `failed` ("interrupted"); they are never rerun (the history key blocks it).
    fn boot(&mut self, machine: &dyn Machine, now_ms: i64, report: &mut TickReport) -> Result<()> {
        self.booted = true;
        for mut record in self.store.list_runs(None, None)? {
            let id = record.automation_id.clone();
            let in_flight = matches!(record.state, RunState::Starting | RunState::Running | RunState::NeedsApproval);
            let ours = record.machine.as_deref().is_none_or(|machine_name| machine_name == self.settings.machine);
            if in_flight && ours && !machine.run_alive(&record) {
                record.state = RunState::Failed;
                record.error = Some(REASON_INTERRUPTED.to_string());
                record.ended_at_ms = Some(now_ms);
                self.store.save_run(&record)?;
                report.interrupted += 1;
            }
            let deferred = record.state == RunState::Skipped && record.skip_reason.as_deref() == Some(REASON_BENCHMARK);
            if deferred {
                self.deferred.entry(id.clone()).or_default().insert(record.scheduled_at_ms);
            } else {
                self.seen.insert((id.clone(), record.scheduled_at_ms));
                if let Some(set) = self.deferred.get_mut(&id) {
                    set.remove(&record.scheduled_at_ms);
                }
            }
        }
        if let Ok(text) = std::fs::read_to_string(self.queue_path())
            && let Ok(queue) = serde_json::from_str::<Vec<Pending>>(&text)
        {
            for pending in queue.iter().filter(|pending| !pending.manual) {
                self.seen.insert((pending.automation_id.clone(), pending.scheduled_ms));
            }
            self.queue = queue;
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
        if !self.booted {
            self.boot(machine, now_ms, &mut report)?;
        }
        let state = self.store.load_scheduler_state().unwrap_or_default();
        let prev_tick = self.last_tick_ms.or(state.last_tick_ms).unwrap_or(now_ms);
        let mut loaded = self.store.list()?;
        if !machine.placement_on() {
            // Only this pass forgets the answer; the stored sidecar keeps it.
            for automation in &mut loaded {
                automation.sidecar.placement = None;
            }
        }
        let by_id: HashMap<&str, &LoadedAutomation> = loaded.iter().map(|automation| (automation.id.as_str(), automation)).collect();

        for manual in control.take_requested() {
            if self.queue.iter().any(|pending| pending.manual && pending.automation_id == manual.automation_id) {
                // Accepted by the API under this id while another is queued: the id still gets its record.
                if let Some(automation) = by_id.get(manual.automation_id.as_str()).copied() {
                    self.record_skip(automation, now_ms, now_ms, "a run of this automation is already queued", Some(manual.run_id), &mut report)?;
                }
                continue;
            }
            self.queue.push(Pending {
                automation_id: manual.automation_id,
                scheduled_ms: now_ms,
                first_ms: now_ms,
                next_check_ms: now_ms,
                wait: Wait::Slot,
                run_id: Some(manual.run_id),
                manual: true,
            });
        }

        let mut next_due: BTreeMap<String, Option<i64>> = BTreeMap::new();
        let mut fresh: Vec<Pending> = Vec::new();
        for automation in &loaded {
            // A file that parses but fails validation still has times: its runs are skipped with the reason.
            let Some(file) = automation.file.as_ref() else { continue };
            let foreign = automation.sidecar.node.as_deref().is_some_and(|node| node != self.settings.machine);
            if foreign {
                self.armed.remove(&automation.id);
                self.deferred.remove(&automation.id);
                continue;
            }
            if file.status != AutomationStatus::Active {
                // Nothing is scheduled while paused, and resuming does not catch up.
                self.armed.remove(&automation.id);
                self.deferred.remove(&automation.id);
                next_due.insert(automation.id.clone(), None);
                continue;
            }
            let after = self.armed.get(&automation.id).copied().unwrap_or_else(|| prev_tick.max(file.created_at));
            let floor = (file.kind == AutomationKind::Heartbeat).then_some(self.settings.heartbeat_floor_minutes);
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
                    if let Some(problem) = automation.validation_error.as_deref().filter(|_| !automation.is_valid()) {
                        if let Some(latest) = due.iter().copied().filter(|time| !self.seen.contains(&(automation.id.clone(), *time))).max() {
                            self.record_skip(automation, latest, now_ms, &format!("invalid file: {problem}"), None, &mut report)?;
                        }
                        continue;
                    }
                    self.plan(automation, file, anchor_ms, due, now_ms, &mut fresh, &mut report)?;
                }
                Err(err) => report.errors.push(format!("{}: {err}", automation.id)),
            }
            self.catch_up_after_benchmark(machine, automation, file, anchor_ms, now_ms, &mut fresh, &mut report)?;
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
        self.admit_queue(machine, &by_id, now_ms, &mut report)?;
        self.save_queue();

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
            wake = wake.min(if matches!(pending.wait, Wait::Model | Wait::Primary) { pending.next_check_ms } else { now_ms + 5_000 });
        }
        wake.max(now_ms + 1)
    }

    /// Splits the due times of one automation into the run to make and the times to record (§4.5).
    #[allow(clippy::too_many_arguments)]
    fn plan(
        &mut self,
        automation: &LoadedAutomation,
        file: &AutomationFile,
        anchor_ms: i64,
        due: Vec<i64>,
        now_ms: i64,
        fresh: &mut Vec<Pending>,
        report: &mut TickReport,
    ) -> Result<()> {
        let due: Vec<i64> = due.into_iter().filter(|time| !self.seen.contains(&(automation.id.clone(), *time))).collect();
        let Some((&latest, older)) = due.split_last() else { return Ok(()) };
        let late = now_ms - latest > ON_TIME_GRACE_MS;

        if file.kind == AutomationKind::Heartbeat {
            // A heartbeat is never caught up: a late one is recorded and the next fires normally.
            if late {
                let reason = format!("{REASON_MISSED_WHILE_OFF} ({} due)", due.len());
                self.record_skip(automation, latest, now_ms, &reason, None, report)?;
            } else {
                self.seen.insert((automation.id.clone(), latest));
                fresh.push(new_pending(&automation.id, latest, now_ms));
            }
            return Ok(());
        }

        for time in older {
            self.record_missed(&automation.id, *time, now_ms, report)?;
        }
        if late && automation.sidecar.placement == Some(Placement::Computer) {
            // AU-1: a computer run happens only while the computer is awake; it is never caught up.
            self.record_skip(automation, latest, now_ms, REASON_COMPUTER_OFF, None, report)?;
            return Ok(());
        }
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
            self.record_skip(automation, latest, now_ms, &format!("{REASON_ALREADY_QUEUED_PREFIX}{last}"), None, report)?;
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
        for time in &times {
            if *time != latest {
                self.record_missed(&automation.id, *time, now_ms, report)?;
            }
        }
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

    fn record_missed(&mut self, id: &str, scheduled_ms: i64, now_ms: i64, report: &mut TickReport) -> Result<()> {
        let record = RunRecord::missed(make_run_id(now_ms), id, scheduled_ms, now_ms, Some(self.settings.machine.clone()));
        self.store.save_run(&record)?;
        self.seen.insert((id.to_string(), scheduled_ms));
        report.missed += 1;
        Ok(())
    }

    /// Writes a skipped record (archived) and, on the third skip in a row, raises one inbox item.
    fn record_skip(&mut self, automation: &LoadedAutomation, scheduled_ms: i64, now_ms: i64, reason: &str, run_id: Option<String>, report: &mut TickReport) -> Result<()> {
        let id = automation.id.as_str();
        let mut record = RunRecord::skipped(run_id.unwrap_or_else(|| make_run_id(now_ms)), id, scheduled_ms, now_ms, Some(self.settings.machine.clone()), reason);
        let deferred = reason == REASON_BENCHMARK && automation.file.as_ref().is_some_and(|file| file.kind == AutomationKind::Cron);
        if self.skip_streak(id, &record) == SKIP_STREAK - 1 {
            record.archived = false;
            record.error = Some(format!("skipped {SKIP_STREAK} times in a row; the last reason: {reason}"));
        }
        self.store.save_run(&record)?;
        if deferred {
            self.deferred.entry(id.to_string()).or_default().insert(scheduled_ms);
        } else {
            self.seen.insert((id.to_string(), scheduled_ms));
        }
        report.skipped.push((id.to_string(), reason.to_string()));
        Ok(())
    }

    /// How many skipped records directly precede `record` in the automation's history.
    fn skip_streak(&self, id: &str, record: &RunRecord) -> usize {
        if record.skip_reason.as_deref().is_some_and(|r| r.starts_with(REASON_ALREADY_QUEUED_PREFIX)) {
            return 0;
        }
        let Ok(mut history) = self.store.list_runs(Some(id), None) else { return 0 };
        history.retain(|other| {
            other.run_id != record.run_id
                && other.scheduled_at_ms <= record.scheduled_at_ms
                && !other.skip_reason.as_deref().is_some_and(|r| r.starts_with(REASON_ALREADY_QUEUED_PREFIX))
        });
        history.iter().rev().take_while(|other| other.state == RunState::Skipped).count()
    }

    fn decide(&self, machine: &dyn Machine, automation: &LoadedAutomation, file: &AutomationFile, pending: &Pending, now_ms: i64) -> Decision {
        let heartbeat = file.kind == AutomationKind::Heartbeat;
        let night_template = automation.sidecar.is_night() && automation.sidecar.role == Some(NightRole::Template);
        if let Some(problem) = machine.project_problem(file) {
            return Decision::Skip(problem);
        }
        if let Some(reason) = machine.launch_blocker(file, &automation.sidecar) {
            return Decision::Skip(reason);
        }
        if heartbeat && machine.automation_running(&automation.id) {
            return Decision::Skip(REASON_STILL_RUNNING.to_string());
        }
        if !pending.manual && machine.benchmark().is_some() {
            return Decision::Skip(REASON_BENCHMARK.to_string());
        }
        // A Night Shift template only queues a task into `night/tasks/`; it runs no model turn and
        // completes synchronously before `night-shift` claims the night runner slot (§4.8).
        if night_template {
            return Decision::Start;
        }
        let model_due = pending.wait != Wait::Model || now_ms >= pending.next_check_ms;
        if model_due && !machine.model_up() {
            if heartbeat || now_ms - pending.first_ms >= MODEL_WINDOW_MS {
                return Decision::Skip(REASON_MODEL_DOWN.to_string());
            }
            return Decision::Wait(Wait::Model);
        }
        if !model_due {
            return Decision::Wait(Wait::Model);
        }
        let night = automation.sidecar.is_night();
        let cap = if night { 1 } else { self.settings.max_parallel.clamp(1, 2) };
        if machine.running(night) >= cap {
            if heartbeat || now_ms - pending.first_ms >= SLOT_WAIT_MS {
                return Decision::Skip(REASON_BUSY.to_string());
            }
            return Decision::Wait(Wait::Slot);
        }
        Decision::Start
    }

    /// Runs the queue in FIFO order: each entry starts, keeps waiting or is skipped.
    fn admit_queue(&mut self, machine: &mut dyn Machine, by_id: &HashMap<&str, &LoadedAutomation>, now_ms: i64, report: &mut TickReport) -> Result<()> {
        let queue = std::mem::take(&mut self.queue);
        let mut keep: Vec<Pending> = Vec::new();
        for mut pending in queue {
            let Some(automation) = by_id.get(pending.automation_id.as_str()).copied() else { continue };
            if automation.sidecar.node.as_deref().is_some_and(|node| node != self.settings.machine) {
                continue;
            }
            let Some(file) = automation.file.as_ref().filter(|_| automation.is_valid()) else { continue };
            if !pending.manual && file.status != AutomationStatus::Active {
                continue;
            }
            if automation.sidecar.placement == Some(Placement::Node) && automation.sidecar.placed_from.is_none() && !automation.sidecar.is_night() {
                if pending.wait == Wait::Primary && now_ms < pending.next_check_ms {
                    keep.push(pending);
                    continue;
                }
                let run_id = pending.run_id.get_or_insert_with(|| make_run_id(now_ms)).clone();
                match machine.place(file, &automation.sidecar, &run_id) {
                    PlaceOutcome::Local => {}
                    PlaceOutcome::Placed(node) => {
                        self.seen.insert((pending.automation_id.clone(), pending.scheduled_ms));
                        report.placed.push((run_id, node));
                        continue;
                    }
                    PlaceOutcome::Refused(reason) => {
                        self.seen.remove(&(pending.automation_id.clone(), pending.scheduled_ms));
                        self.record_skip(automation, pending.scheduled_ms, now_ms, &reason, pending.run_id.clone(), report)?;
                        continue;
                    }
                    PlaceOutcome::Unreachable => {
                        if file.kind == AutomationKind::Heartbeat || now_ms - pending.first_ms >= MODEL_WINDOW_MS {
                            self.seen.remove(&(pending.automation_id.clone(), pending.scheduled_ms));
                            self.record_skip(automation, pending.scheduled_ms, now_ms, REASON_PRIMARY_DOWN, pending.run_id.clone(), report)?;
                        } else {
                            pending.wait = Wait::Primary;
                            pending.next_check_ms = now_ms + PLACE_RETRY_MS;
                            keep.push(pending);
                        }
                        continue;
                    }
                }
            }
            match self.decide(machine, automation, file, &pending, now_ms) {
                Decision::Start => self.start(machine, automation, file, &pending, now_ms, report)?,
                Decision::Wait(wait) => {
                    if wait == Wait::Model && (pending.wait != Wait::Model || now_ms >= pending.next_check_ms) {
                        pending.next_check_ms = now_ms + MODEL_RETRY_MS;
                    }
                    pending.wait = wait;
                    keep.push(pending);
                }
                Decision::Skip(reason) => {
                    self.seen.remove(&(pending.automation_id.clone(), pending.scheduled_ms));
                    self.record_skip(automation, pending.scheduled_ms, now_ms, &reason, pending.run_id.clone(), report)?;
                }
            }
        }
        self.queue = keep;
        Ok(())
    }

    fn start(&mut self, machine: &mut dyn Machine, automation: &LoadedAutomation, file: &AutomationFile, pending: &Pending, now_ms: i64, report: &mut TickReport) -> Result<()> {
        let run_id = pending.run_id.clone().unwrap_or_else(|| make_run_id(now_ms));
        let mut record = RunRecord::starting(run_id.clone(), automation.id.clone(), pending.scheduled_ms, now_ms, Some(self.settings.machine.clone()));
        self.store.save_run(&record)?;
        self.seen.insert((automation.id.clone(), pending.scheduled_ms));
        if let Err(reason) = machine.start(file, &automation.sidecar, &record) {
            record.state = RunState::Failed;
            record.findings = true;
            record.archived = false;
            record.error = Some(reason);
            record.ended_at_ms = Some(now_ms);
            self.store.save_run(&record)?;
        }
        report.started.push(run_id);
        Ok(())
    }
}

fn new_pending(id: &str, scheduled_ms: i64, now_ms: i64) -> Pending {
    Pending { automation_id: id.to_string(), scheduled_ms, first_ms: now_ms, next_check_ms: now_ms, wait: Wait::Slot, run_id: None, manual: false }
}
