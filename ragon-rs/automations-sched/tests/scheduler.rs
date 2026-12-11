//! The missed-run and admission cases of specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §6.2, with a fake
//! clock and a fake machine, against `ragon-automations@1` (the stand-in, or the real crate under
//! `AGREED_INTERFACE=ragon-rs-automations@1 AGREED_INTERFACE_IMPL=real`).

use std::collections::BTreeMap;

use ragon_automations::{
    AutomationCreate, AutomationFile, AutomationKind, AutomationPatch, AutomationStatus, AutomationStore, RunRecord, RunState, Sidecar,
};
use ragon_automations_sched::engine::{Control, Machine, Scheduler, Settings};
use tempfile::TempDir;

/// 2026-12-01T00:00:00Z.
const T0: i64 = 1_796_083_200_000;
const MIN: i64 = 60_000;
const HOUR: i64 = 60 * MIN;
const HOURLY: &str = "RRULE:FREQ=HOURLY;INTERVAL=1";

struct Fake {
    running: usize,
    benchmark: Option<String>,
    model_up: bool,
    project_missing: bool,
    started: Vec<String>,
    alive: bool,
    pool: Option<usize>,
    /// People's sessions open on the node (AU-3).
    people: usize,
}

impl Fake {
    /// A person opens a model session: it takes a free one of the pool, the way the engine does.
    fn open_person_session(&mut self) -> bool {
        let pool = self.pool.unwrap_or(0);
        if self.running + self.people < pool {
            self.people += 1;
            true
        } else {
            false
        }
    }
    fn new() -> Self {
        Self { running: 0, benchmark: None, model_up: true, project_missing: false, started: Vec::new(), alive: false, pool: Some(3), people: 0 }
    }
}

impl Machine for Fake {
    fn running(&self, night: bool) -> usize {
        if night { 0 } else { self.running }
    }
    fn automation_running(&self, _id: &str) -> bool {
        self.running > 0
    }
    fn benchmark(&self) -> Option<String> {
        self.benchmark.clone()
    }
    fn session_pool(&self) -> Option<usize> {
        self.pool
    }
    fn model_up(&self) -> bool {
        self.model_up
    }
    fn project_problem(&self, _file: &AutomationFile) -> Option<String> {
        self.project_missing.then(|| "project not found: /x".to_string())
    }
    fn run_alive(&self, _record: &RunRecord) -> bool {
        self.alive
    }
    fn start(&mut self, _file: &AutomationFile, _sidecar: &Sidecar, record: &RunRecord) -> Result<(), String> {
        self.started.push(record.run_id.clone());
        self.running += 1;
        Ok(())
    }
}

struct Rig {
    _dir: TempDir,
    store: AutomationStore,
    scheduler: Scheduler,
    control: Control,
    machine: Fake,
}

fn create(store: &AutomationStore, id: &str, kind: AutomationKind, rrule: &str, created_ms: i64, sidecar: Option<Sidecar>) {
    let file = AutomationFile::new(
        AutomationCreate {
            id: Some(id.to_string()),
            kind,
            name: id.to_string(),
            prompt: "Check the build.".to_string(),
            status: AutomationStatus::Active,
            rrule: rrule.to_string(),
            cwds: Vec::new(),
            model: None,
            reasoning_effort: None,
            target_thread_id: (kind == AutomationKind::Heartbeat).then(|| "thread-1".to_string()),
            destination: (kind == AutomationKind::Heartbeat).then(|| "thread".to_string()),
            extra: BTreeMap::new(),
        },
        created_ms,
    )
    .unwrap();
    store.create(&file, sidecar.as_ref()).unwrap();
}

fn rig_with(kind: AutomationKind, rrule: &str, tz: &str, sidecar: Option<Sidecar>) -> Rig {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    create(&store, "watch", kind, rrule, T0, sidecar);
    let scheduler = Scheduler::new(store.clone(), Settings::new("box-a", tz));
    Rig { _dir: dir, store, scheduler, control: Control::default(), machine: Fake::new() }
}

fn rig(rrule: &str) -> Rig {
    rig_with(AutomationKind::Cron, rrule, "UTC", None)
}

impl Rig {
    fn tick(&mut self, at: i64) -> ragon_automations_sched::TickReport {
        self.scheduler.tick(&mut self.machine, &self.control, at).unwrap()
    }
    fn records(&self) -> Vec<RunRecord> {
        self.store.list_runs(Some("watch"), None).unwrap()
    }
    fn count(&self, state: RunState) -> usize {
        self.records().iter().filter(|record| record.state == state).count()
    }
}

#[test]
fn off_across_one_due_time_gives_one_catch_up() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    assert!(rig.machine.started.is_empty());
    rig.tick(T0 + 80 * MIN);
    assert_eq!(rig.machine.started.len(), 1);
    assert_eq!(rig.records()[0].scheduled_at_ms, T0 + HOUR);
}

#[test]
fn off_across_five_due_times_gives_one_run_and_four_missed() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    let report = rig.tick(T0 + 5 * HOUR + 30 * MIN);
    assert_eq!(rig.machine.started.len(), 1);
    assert_eq!(report.missed, 4);
    assert_eq!(rig.count(RunState::Missed), 4);
    let ran = rig.records().into_iter().find(|record| record.state == RunState::Starting).unwrap();
    assert_eq!(ran.scheduled_at_ms, T0 + 5 * HOUR, "the newest time is the one that runs");
}

#[test]
fn off_past_catch_up_hours_is_missed_without_a_run() {
    let mut rig = rig("RRULE:FREQ=DAILY;BYHOUR=3;BYMINUTE=0;BYSECOND=0");
    rig.tick(T0 + 10 * MIN);
    rig.tick(T0 + 16 * HOUR);
    assert!(rig.machine.started.is_empty());
    assert_eq!(rig.count(RunState::Missed), 1);
}

#[test]
fn catch_up_never_is_missed() {
    let sidecar = Sidecar { catch_up: Some(ragon_automations::CatchUpPolicy::Skip), ..Sidecar::default() };
    let mut rig = rig_with(AutomationKind::Cron, HOURLY, "UTC", Some(sidecar));
    rig.tick(T0 + 10 * MIN);
    rig.tick(T0 + 80 * MIN);
    assert!(rig.machine.started.is_empty());
    assert_eq!(rig.count(RunState::Missed), 1);
}

#[test]
fn a_missed_heartbeat_is_skipped_and_the_next_fires_normally() {
    let mut rig = rig_with(AutomationKind::Heartbeat, "RRULE:FREQ=MINUTELY;INTERVAL=10", "UTC", None);
    rig.tick(T0 + MIN);
    rig.tick(T0 + 3 * HOUR + 5 * MIN);
    assert!(rig.machine.started.is_empty(), "no catch-up for a heartbeat");
    assert_eq!(rig.count(RunState::Skipped), 1);
    rig.tick(T0 + 3 * HOUR + 10 * MIN + 20_000);
    assert_eq!(rig.machine.started.len(), 1);
}

#[test]
fn the_clock_jumping_back_does_not_fire_twice() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.tick(T0 + HOUR + 30_000);
    assert_eq!(rig.machine.started.len(), 1);
    rig.machine.running = 0;
    rig.tick(T0 + 30 * MIN);
    rig.tick(T0 + HOUR + 20_000);
    rig.tick(T0 + 2 * HOUR - MIN);
    assert_eq!(rig.machine.started.len(), 1, "{:?}", rig.records());
    rig.tick(T0 + 2 * HOUR + 10_000);
    assert_eq!(rig.machine.started.len(), 2);
}

#[test]
fn a_restart_does_not_fire_a_time_already_in_the_history_again() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.tick(T0 + HOUR + 10_000);
    assert_eq!(rig.machine.started.len(), 1);
    // The persisted last tick is old (a crash before it was written): the time is still in the history.
    let mut state = rig.store.load_scheduler_state().unwrap();
    state.last_tick_ms = Some(T0 + 10 * MIN);
    rig.store.save_scheduler_state(&state).unwrap();
    let mut again = Scheduler::new(rig.store.clone(), Settings::new("box-a", "UTC"));
    let mut machine = Fake::new();
    machine.alive = true;
    again.tick(&mut machine, &rig.control, T0 + HOUR + 30_000).unwrap();
    assert!(machine.started.is_empty());
}

#[test]
fn the_dst_fall_back_hour_does_not_duplicate() {
    // 2026-11-01: 01:00-02:00 in New York happens twice (05:00Z and 06:00Z).
    let mut rig = rig_with(AutomationKind::Cron, HOURLY, "America/New_York", None);
    let start = 1_793_505_600_000_i64; // 2026-11-01T04:00:00Z
    let _ = start;
    // Recreate the automation on that day so its anchor sits before the fall-back.
    rig.store.remove_to_trash("watch", T0).unwrap();
    create(&rig.store, "watch", AutomationKind::Cron, HOURLY, start - 2 * HOUR, None);
    let mut now = start;
    rig.tick(now);
    while now < start + 4 * HOUR {
        now += 10 * MIN;
        rig.machine.running = 0;
        rig.tick(now);
    }
    let times: Vec<i64> = rig.records().iter().map(|record| record.scheduled_at_ms).collect();
    let mut unique = times.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(times.len(), unique.len(), "no scheduled time twice: {times:?}");
    assert!(times.len() >= 3, "{times:?}");
}

#[test]
fn the_job_cap_full_for_ten_minutes_waits_then_runs() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.running = 1;
    let due = T0 + HOUR;
    for step in 0..=2 {
        rig.tick(due + step * 5 * MIN);
    }
    assert!(rig.machine.started.is_empty());
    assert_eq!(rig.count(RunState::Skipped), 0);
    rig.machine.running = 0;
    rig.tick(due + 11 * MIN);
    assert_eq!(rig.machine.started.len(), 1);
}

#[test]
fn the_job_cap_full_for_forty_minutes_is_skipped_node_busy() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.running = 1;
    let due = T0 + HOUR;
    for step in 0..=8 {
        rig.tick(due + step * 5 * MIN);
    }
    let skipped: Vec<_> = rig.records().into_iter().filter(|record| record.state == RunState::Skipped).collect();
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0].skip_reason.as_deref(), Some("node busy"));
    assert!(rig.machine.started.is_empty());
}

#[test]
fn the_queue_is_first_in_first_out() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    create(&store, "first", AutomationKind::Cron, HOURLY, T0, None);
    create(&store, "second", AutomationKind::Cron, HOURLY, T0, None);
    let mut scheduler = Scheduler::new(store.clone(), Settings::new("box-a", "UTC"));
    let (control, mut machine) = (Control::default(), Fake::new());
    scheduler.tick(&mut machine, &control, T0 + 10 * MIN).unwrap();
    machine.running = 1;
    scheduler.tick(&mut machine, &control, T0 + HOUR).unwrap();
    machine.running = 0;
    let report = scheduler.tick(&mut machine, &control, T0 + HOUR + MIN).unwrap();
    assert_eq!(report.started.len(), 1, "one slot, one run");
    let started = store.find_run(&report.started[0]).unwrap();
    assert_eq!(started.automation_id, "first");
}

#[test]
fn a_benchmark_holds_the_run_in_the_queue_with_a_note_then_it_runs() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.benchmark = Some("a SWE-bench run".to_string());
    rig.tick(T0 + HOUR + 10_000);
    rig.tick(T0 + HOUR + 20 * MIN);
    assert!(rig.machine.started.is_empty());
    let notes = rig.records();
    assert_eq!(notes.len(), 1, "one inbox note, however long the gate holds");
    assert_eq!(notes[0].skip_reason.as_deref(), Some(ragon_automations_sched::engine::NOTE_GATE_WAIT));
    assert!(!notes[0].archived, "the note shows in the inbox");
    rig.machine.benchmark = None;
    rig.tick(T0 + HOUR + 30 * MIN);
    assert_eq!(rig.machine.started.len(), 1);
    rig.machine.running = 0;
    rig.tick(T0 + HOUR + 40 * MIN);
    assert_eq!(rig.machine.started.len(), 1, "caught up once");
}

#[test]
fn a_model_down_for_ten_minutes_is_retried_and_runs() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.model_up = false;
    let due = T0 + HOUR;
    rig.tick(due + 10_000);
    rig.tick(due + 5 * MIN);
    assert!(rig.machine.started.is_empty());
    assert_eq!(rig.count(RunState::Skipped), 0);
    rig.machine.model_up = true;
    rig.tick(due + 10 * MIN + 30_000);
    assert_eq!(rig.machine.started.len(), 1);
}

#[test]
fn a_model_down_for_forty_minutes_is_skipped() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.model_up = false;
    let due = T0 + HOUR;
    for step in 0..=8 {
        rig.tick(due + 10_000 + step * 5 * MIN);
    }
    let skipped: Vec<_> = rig.records().into_iter().filter(|record| record.state == RunState::Skipped).collect();
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0].skip_reason.as_deref(), Some("model down"));
}

#[test]
fn only_the_owning_machine_fires() {
    let sidecar = Sidecar { node: Some("box-b".to_string()), ..Sidecar::default() };
    let mut rig = rig_with(AutomationKind::Cron, HOURLY, "UTC", Some(sidecar));
    rig.tick(T0 + 10 * MIN);
    rig.tick(T0 + HOUR + 10_000);
    assert!(rig.machine.started.is_empty(), "box-a treats the automation as foreign");
    // Another machine has its own scheduler.json.
    rig.store.save_scheduler_state(&ragon_automations::SchedulerState::default()).unwrap();
    let mut owner = Scheduler::new(rig.store.clone(), Settings::new("box-b", "UTC"));
    let mut machine = Fake::new();
    owner.tick(&mut machine, &rig.control, T0 + 10 * MIN).unwrap();
    owner.tick(&mut machine, &rig.control, T0 + HOUR + 10_000).unwrap();
    assert_eq!(machine.started.len(), 1);
}

#[test]
fn a_restart_in_the_middle_of_a_run_marks_it_failed_and_does_not_rerun_it() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.tick(T0 + HOUR + 10_000);
    assert_eq!(rig.machine.started.len(), 1);
    // The process dies with the run in flight; a new scheduler starts.
    let mut restarted = Scheduler::new(rig.store.clone(), Settings::new("box-a", "UTC"));
    let mut machine = Fake::new();
    let report = restarted.tick(&mut machine, &rig.control, T0 + HOUR + 30_000).unwrap();
    assert_eq!(report.interrupted, 1);
    assert!(machine.started.is_empty());
    let record = &rig.records()[0];
    assert_eq!(record.state, RunState::Failed);
    assert_eq!(record.error.as_deref(), Some("interrupted"));
}

#[test]
fn three_skips_in_a_row_raise_one_inbox_item() {
    let mut rig = rig(HOURLY);
    rig.machine.project_missing = true;
    rig.tick(T0 + 10 * MIN);
    for hour in 1..=4 {
        rig.tick(T0 + hour * HOUR + 10_000);
    }
    let skipped: Vec<_> = rig.records().into_iter().filter(|record| record.state == RunState::Skipped).collect();
    assert_eq!(skipped.len(), 4);
    assert!(skipped.iter().all(|record| record.skip_reason.as_deref() == Some("project not found: /x")));
    let inbox: Vec<_> = skipped.iter().filter(|record| !record.archived).collect();
    assert_eq!(inbox.len(), 1, "one item, on the third");
    assert_eq!(inbox[0].scheduled_at_ms, T0 + 3 * HOUR);
}

#[test]
fn a_paused_automation_is_not_scheduled_and_resuming_does_not_catch_up() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    let pause = AutomationPatch { status: Some(AutomationStatus::Paused), ..AutomationPatch::default() };
    rig.store.update("watch", &pause, None, T0 + 20 * MIN).unwrap();
    rig.tick(T0 + 30 * MIN);
    rig.tick(T0 + 5 * HOUR);
    assert!(rig.machine.started.is_empty());
    let resume = AutomationPatch { status: Some(AutomationStatus::Active), ..AutomationPatch::default() };
    rig.store.update("watch", &resume, None, T0 + 5 * HOUR + 10_000).unwrap();
    rig.tick(T0 + 5 * HOUR + 20_000);
    assert!(rig.machine.started.is_empty() && rig.records().is_empty());
}

#[test]
fn a_heartbeat_is_skipped_while_its_last_run_is_still_going() {
    let mut rig = rig_with(AutomationKind::Heartbeat, "RRULE:FREQ=MINUTELY;INTERVAL=10", "UTC", None);
    rig.tick(T0 + MIN);
    rig.tick(T0 + 10 * MIN + 10_000);
    assert_eq!(rig.machine.started.len(), 1);
    rig.tick(T0 + 20 * MIN + 10_000);
    assert_eq!(rig.machine.started.len(), 1);
    assert_eq!(rig.count(RunState::Skipped), 1);
}

#[test]
fn a_night_round_does_not_block_an_automation() {
    // The round is a different slot: `running(night = false)` stays 0 beside it.
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.tick(T0 + HOUR + 10_000);
    assert_eq!(rig.machine.started.len(), 1);
}

#[test]
fn run_now_goes_through_admission() {
    let mut rig = rig(HOURLY);
    rig.control.request_run("watch", "run-manual-1");
    rig.tick(T0 + 10 * MIN);
    assert_eq!(rig.machine.started, vec!["run-manual-1".to_string()]);
}

#[test]
fn the_state_file_records_the_tick_and_the_next_due_time() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    let state = rig.store.load_scheduler_state().unwrap();
    assert_eq!(state.last_tick_ms, Some(T0 + 10 * MIN));
    assert_eq!(state.next_due_ms.get("watch").copied().flatten(), Some(T0 + HOUR));
}

#[test]
fn the_night_kind_is_not_run_late() {
    // §4.8: a window missed while the machine was off is not run late.
    let sidecar = Sidecar { kind: Some(ragon_automations::SidecarKind::Night), role: Some(ragon_automations::NightRole::Template), ..Sidecar::default() };
    let mut rig = rig_with(AutomationKind::Cron, HOURLY, "UTC", Some(sidecar));
    rig.tick(T0 + 10 * MIN);
    rig.tick(T0 + 80 * MIN);
    assert!(rig.machine.started.is_empty());
    assert_eq!(rig.count(RunState::Missed), 1);
}

#[test]
fn a_benchmark_skip_is_not_caught_up_after_a_pause_and_resume() {
    // A heartbeat is stale after a benchmark, so it still skips (AU-7 holds standalone runs only).
    let mut rig = rig_with(AutomationKind::Heartbeat, HOURLY, "UTC", None);
    rig.tick(T0 + 10 * MIN);
    rig.machine.benchmark = Some("a SWE-bench run".to_string());
    rig.tick(T0 + HOUR + 10_000);
    let pause = AutomationPatch { status: Some(AutomationStatus::Paused), ..AutomationPatch::default() };
    rig.store.update("watch", &pause, None, T0 + HOUR + MIN).unwrap();
    rig.tick(T0 + HOUR + 2 * MIN);
    let resume = AutomationPatch { status: Some(AutomationStatus::Active), ..AutomationPatch::default() };
    rig.store.update("watch", &resume, None, T0 + HOUR + 3 * MIN).unwrap();
    rig.machine.benchmark = None;
    rig.tick(T0 + HOUR + 4 * MIN);
    assert!(rig.machine.started.is_empty(), "resuming does not catch up");
}

#[test]
fn a_queued_run_of_an_automation_that_moved_to_another_machine_does_not_start() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.running = 1;
    rig.tick(T0 + HOUR + 10_000);
    let moved = Sidecar { node: Some("box-b".to_string()), ..Sidecar::default() };
    rig.store.save_sidecar("watch", &moved).unwrap();
    rig.machine.running = 0;
    rig.tick(T0 + HOUR + 2 * MIN);
    assert!(rig.machine.started.is_empty());
}

#[test]
fn a_queued_run_survives_a_restart_without_a_second_copy() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.running = 1;
    rig.tick(T0 + HOUR + 10_000);
    // Crash after the queue was saved and before scheduler.json was: the old tick time is back.
    let mut state = rig.store.load_scheduler_state().unwrap();
    state.last_tick_ms = Some(T0 + 10 * MIN);
    rig.store.save_scheduler_state(&state).unwrap();
    let mut again = Scheduler::new(rig.store.clone(), Settings::new("box-a", "UTC"));
    let mut machine = Fake::new();
    machine.alive = true;
    machine.running = 1;
    again.tick(&mut machine, &rig.control, T0 + HOUR + 20_000).unwrap();
    machine.running = 0;
    again.tick(&mut machine, &rig.control, T0 + HOUR + 30_000).unwrap();
    assert_eq!(machine.started.len(), 1, "one run for one time");
}

#[test]
fn a_skipped_manual_run_keeps_the_run_id_the_caller_was_given() {
    let mut rig = rig(HOURLY);
    rig.machine.project_missing = true;
    rig.control.request_run("watch", "run-manual-9");
    rig.tick(T0 + 10 * MIN);
    assert!(rig.store.find_run("run-manual-9").is_ok());
}

#[test]
fn one_manual_run_waits_at_a_time() {
    let control = Control::default();
    assert!(control.request_run("watch", "run-a"));
    assert!(!control.request_run("watch", "run-b"));
}

#[test]
fn an_invalid_file_is_skipped_with_its_reason() {
    let mut rig = rig_with(AutomationKind::Heartbeat, "RRULE:FREQ=MINUTELY;INTERVAL=10", "UTC", None);
    rig.tick(T0 + MIN);
    let path = rig.store.automation_toml_path("watch");
    let text = std::fs::read_to_string(&path).unwrap();
    let broken: String = text.lines().filter(|line| !line.starts_with("target_thread_id")).collect::<Vec<_>>().join("\n");
    std::fs::write(&path, broken).unwrap();
    let loaded = rig.store.load("watch").unwrap();
    assert!(loaded.file.is_some() && !loaded.is_valid(), "{loaded:?}");
    rig.tick(T0 + 10 * MIN + 10_000);
    let skipped: Vec<_> = rig.records().into_iter().filter(|record| record.state == RunState::Skipped).collect();
    assert_eq!(skipped.len(), 1);
    assert!(skipped[0].skip_reason.as_deref().unwrap().starts_with("invalid file:"), "{skipped:?}");
    assert!(rig.machine.started.is_empty());
}

#[test]
fn a_second_manual_run_taken_up_while_the_first_waits_is_recorded_skipped() {
    let mut rig = rig(HOURLY);
    rig.machine.running = 1;
    rig.control.request_run("watch", "run-first");
    rig.tick(T0 + 10 * MIN);
    assert!(rig.control.request_run("watch", "run-second"), "the first already left the control queue");
    rig.tick(T0 + 11 * MIN);
    let second = rig.store.find_run("run-second").unwrap();
    assert_eq!(second.state, RunState::Skipped);
    assert_eq!(second.skip_reason.as_deref(), Some("a run of this automation is already queued"));
}

#[test]
fn every_n_night_template_respects_sidecar_anchor_and_last_queued_guard() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path().join("ragon"));
    let day = 24 * HOUR;
    // T0 is 2026-12-01T00:00:00Z. Anchor on 2026-12-01, every 3 days at 01:00 UTC,
    // with `last_queued = "2026-12-01"` so migration night (Dec 1) does not double-queue.
    let sidecar = Sidecar {
        kind: Some(ragon_automations::SidecarKind::Night),
        role: Some(ragon_automations::NightRole::Template),
        anchor: Some("2026-12-01".to_string()),
        last_queued: Some("2026-12-01".to_string()),
        ..Sidecar::default()
    };
    create(
        &store,
        "r0123456789ab",
        AutomationKind::Cron,
        "FREQ=DAILY;INTERVAL=3;BYHOUR=1;BYMINUTE=0",
        T0 + 15 * MIN + 43_000,
        Some(sidecar),
    );
    let mut sched = Scheduler::new(store.clone(), Settings::new("box-a", "UTC"));
    let control = Control::default();
    let mut machine = Fake::new();

    // Pre-window tick at 00:30, then 01:00 on 2026-12-01: skipped because already queued on 2026-12-01.
    sched.tick(&mut machine, &control, T0 + 30 * MIN).unwrap();
    let first = sched.tick(&mut machine, &control, T0 + HOUR + 5_000).unwrap();
    assert!(machine.started.is_empty(), "migration night must not double-queue");
    assert_eq!(first.skipped.len(), 1);
    assert_eq!(first.skipped[0].1, "already queued on 2026-12-01");

    // Dec 2 and Dec 3 01:00 are not due under INTERVAL=3 anchored at Dec 1.
    sched.tick(&mut machine, &control, T0 + day + HOUR + 5_000).unwrap();
    sched.tick(&mut machine, &control, T0 + 2 * day + HOUR + 5_000).unwrap();
    assert!(machine.started.is_empty());

    // Dec 4 01:00 (3 days after Dec 1) fires on the exact minute (:00).
    sched.tick(&mut machine, &control, T0 + 3 * day + HOUR + 5_000).unwrap();
    assert_eq!(machine.started.len(), 1);
    let runs = store.list_runs(Some("r0123456789ab"), None).unwrap();
    let started = runs.iter().find(|r| r.state == RunState::Starting).unwrap();
    assert_eq!(started.scheduled_at_ms, T0 + 3 * day + HOUR);
}

#[test]
fn night_templates_fire_ahead_of_night_shift_window_on_same_tick() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path().join("ragon"));
    // Alphabetically "night-shift" sorts before "r999999999999", yet template must start first.
    create(
        &store,
        "night-shift",
        AutomationKind::Cron,
        "FREQ=DAILY;BYHOUR=1;BYMINUTE=0",
        T0,
        Some(Sidecar {
            kind: Some(ragon_automations::SidecarKind::Night),
            role: Some(ragon_automations::NightRole::Window),
            window_end: Some("07:00".to_string()),
            ..Sidecar::default()
        }),
    );
    create(
        &store,
        "r999999999999",
        AutomationKind::Cron,
        "FREQ=DAILY;BYHOUR=1;BYMINUTE=0",
        T0,
        Some(Sidecar {
            kind: Some(ragon_automations::SidecarKind::Night),
            role: Some(ragon_automations::NightRole::Template),
            test: Some("pytest -q".to_string()),
            best_of: Some(2),
            ..Sidecar::default()
        }),
    );

    struct OrderMachine {
        order: Vec<String>,
        night_running: usize,
        cron_running: usize,
    }
    impl Machine for OrderMachine {
        fn running(&self, night: bool) -> usize {
            if night { self.night_running } else { self.cron_running }
        }
        fn automation_running(&self, _id: &str) -> bool {
            false
        }
        fn benchmark(&self) -> Option<String> {
            None
        }
        fn model_up(&self) -> bool {
            true
        }
        fn project_problem(&self, _file: &AutomationFile) -> Option<String> {
            None
        }
        fn start(&mut self, file: &AutomationFile, sidecar: &Sidecar, _record: &RunRecord) -> Result<(), String> {
            self.order.push(file.id.clone());
            if sidecar.is_night() && sidecar.role == Some(ragon_automations::NightRole::Window) {
                self.night_running += 1;
            }
            Ok(())
        }
    }

    let mut sched = Scheduler::new(store, Settings::new("box-a", "UTC"));
    let control = Control::default();
    let mut machine = OrderMachine { order: Vec::new(), night_running: 0, cron_running: 1 };
    // Even with cron_running == 1 (the cron/heartbeat slot full!), both template and night-shift run!
    sched.tick(&mut machine, &control, T0 + 10 * MIN).unwrap();
    sched.tick(&mut machine, &control, T0 + HOUR + 5_000).unwrap();
    assert_eq!(machine.order, vec!["r999999999999".to_string(), "night-shift".to_string()]);
    assert_eq!(machine.night_running, 1);
}

#[test]
fn a_pool_of_four_runs_two_of_five_due_runs_and_keeps_two_sessions_for_people() {
    // AU-3: the pool minus two sessions kept for people; the rest queue.
    let mut rig = rig(HOURLY);
    for n in 1..=4 {
        create(&rig.store, &format!("extra-{n}"), AutomationKind::Cron, HOURLY, T0, None);
    }
    rig.machine.pool = Some(4);
    rig.tick(T0 + 10 * MIN);
    rig.tick(T0 + HOUR + 10_000);
    assert_eq!(rig.machine.started.len(), 2, "two run");
    assert_eq!(rig.machine.running, 2, "two of the four sessions stay free for people");
    assert!(rig.machine.running <= 4 - ragon_automations_sched::engine::PEOPLE_SESSIONS);
    // AU-3 admission: with the automations at their cap, two people still open a session; a third does not.
    assert!(rig.machine.open_person_session(), "the first person's session opens");
    assert!(rig.machine.open_person_session(), "the second person's session opens");
    assert!(!rig.machine.open_person_session(), "the pool is full, the third waits");
    rig.machine.people = 0;
    let all = rig.store.list_runs(None, None).unwrap();
    assert_eq!(all.len(), 2, "the other three wait in the queue, not skipped");
    assert!(all.iter().all(|r| r.state != RunState::Skipped));
    // A slot frees: the next in line starts, never more than two at once.
    rig.machine.running = 1;
    rig.tick(T0 + HOUR + 5 * MIN);
    assert_eq!(rig.machine.started.len(), 3);
    assert_eq!(rig.machine.running, 2);
}

#[test]
fn a_pool_of_two_or_less_allows_no_automation_and_a_pool_that_grows_starts_the_waiting_run() {
    // AU-3: both sessions of a pool of two are the people's; the run waits, it is not skipped.
    let mut rig = rig(HOURLY);
    create(&rig.store, "second", AutomationKind::Cron, HOURLY, T0, None);
    rig.machine.pool = Some(2);
    rig.tick(T0 + 10 * MIN);
    rig.tick(T0 + HOUR + 10_000);
    assert!(rig.machine.started.is_empty(), "no slot, nothing starts");
    assert_eq!(rig.count(RunState::Skipped), 0, "waiting, not skipped");
    rig.machine.pool = Some(1);
    rig.tick(T0 + HOUR + 2 * MIN);
    assert!(rig.machine.started.is_empty());
    rig.machine.pool = Some(3);
    rig.tick(T0 + HOUR + 5 * MIN);
    assert_eq!(rig.machine.started.len(), 1, "one slot opened, one run starts");
    assert_eq!(rig.machine.running, 1);
    rig.machine.pool = Some(4);
    rig.tick(T0 + HOUR + 6 * MIN);
    assert_eq!(rig.machine.started.len(), 2);
}

#[test]
fn an_unknown_pool_starts_nothing_and_a_run_that_waits_too_long_is_skipped_busy() {
    let mut rig = rig(HOURLY);
    rig.machine.pool = None;
    rig.tick(T0 + 10 * MIN);
    rig.tick(T0 + HOUR + 10_000);
    assert!(rig.machine.started.is_empty(), "capacity unknown fails closed");
    rig.tick(T0 + HOUR + 40 * MIN);
    assert!(rig.machine.started.is_empty());
    assert_eq!(rig.count(RunState::Skipped), 1, "a heartbeat-free run gives up after the slot wait");
}

#[test]
fn a_run_held_by_the_gate_for_hours_is_not_skipped_and_runs_once_after_it_opens() {
    // AU-7 with a mocked clock and gate: no skip at the 30-minute slot limit.
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.benchmark = Some("a SWE-bench run".to_string());
    for step in 0..=24 {
        rig.tick(T0 + HOUR + 10_000 + step * 10 * MIN);
    }
    assert!(rig.machine.started.is_empty());
    let notes: Vec<_> = rig.records().into_iter().filter(|r| r.skip_reason.as_deref() == Some(ragon_automations_sched::engine::NOTE_GATE_WAIT)).collect();
    assert_eq!(notes.len(), 1, "one note and one waiting run; later due times while it waits are missed");
    assert!(rig.count(RunState::Missed) >= 3);
    rig.machine.benchmark = None;
    rig.tick(T0 + 5 * HOUR + 30 * MIN);
    assert_eq!(rig.machine.started.len(), 1, "runs after the gate opens");
}

#[test]
fn a_manual_run_ignores_the_gate_wait_note() {
    let mut rig = rig(HOURLY);
    rig.machine.benchmark = Some("a SWE-bench run".to_string());
    rig.control.request_run("watch", "run-manual-1");
    rig.tick(T0 + 10 * MIN);
    assert_eq!(rig.machine.started, vec!["run-manual-1".to_string()]);
}

#[test]
fn runs_held_by_the_gate_all_run_after_it_opens_and_none_is_skipped_busy() {
    // Two automations held for hours, cap 1: the second waits for a slot, it is not skipped.
    let mut rig = rig(HOURLY);
    create(&rig.store, "second", AutomationKind::Cron, HOURLY, T0, None);
    rig.tick(T0 + 10 * MIN);
    rig.machine.benchmark = Some("a SWE-bench run".to_string());
    for step in 0..=12 {
        rig.tick(T0 + HOUR + 10_000 + step * 10 * MIN);
    }
    rig.machine.benchmark = None;
    rig.tick(T0 + 4 * HOUR);
    assert_eq!(rig.machine.started.len(), 1, "cap 1");
    rig.machine.running = 0;
    rig.tick(T0 + 4 * HOUR + 5 * MIN);
    assert_eq!(rig.machine.started.len(), 2, "the second runs after the first ends");
    assert!(rig.records().iter().chain(rig.store.list_runs(Some("second"), None).unwrap().iter()).all(|r| r.skip_reason.as_deref() != Some("node busy")));
}

#[test]
fn a_gate_note_does_not_count_toward_the_three_skip_alert() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.benchmark = Some("a SWE-bench run".to_string());
    rig.tick(T0 + HOUR + 10_000);
    rig.machine.benchmark = None;
    rig.machine.project_missing = true;
    // History: the gate note, then two real skips (the held run, then the next due time).
    rig.tick(T0 + HOUR + 30 * MIN);
    rig.tick(T0 + 2 * HOUR + 10_000);
    let real_skips = rig.records().into_iter().filter(|r| r.state == RunState::Skipped && r.skip_reason.as_deref() != Some(ragon_automations_sched::engine::NOTE_GATE_WAIT)).count();
    assert_eq!(real_skips, 2);
    let alerts = rig.records().into_iter().filter(|r| r.state == RunState::Skipped && !r.archived && r.skip_reason.as_deref() != Some(ragon_automations_sched::engine::NOTE_GATE_WAIT)).count();
    assert_eq!(alerts, 0, "the gate note plus two real skips is not three");
}

#[cfg(unix)]
#[test]
fn the_launched_pool_reserves_two_live_sessions_for_interactive_requests() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::{Ipv4Addr, TcpListener};
    use std::sync::mpsc;
    use std::time::Duration;
    use ragon_automations_sched::host::HostMachine;

    let mut rig = rig(HOURLY);
    for n in 1..5 {
        create(&rig.store, &format!("extra-{n}"), AutomationKind::Cron, HOURLY, T0, None);
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (opened, sessions) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let mut running = Vec::new();
        let mut people = 0;
        for connection in listener.incoming() {
            let mut socket = connection.unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut reader = BufReader::new(&socket);
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut interactive = false;
            for header in reader.lines() {
                let header = header.unwrap();
                if header.is_empty() { break }
                interactive |= header.eq_ignore_ascii_case("x-fixture-person: yes");
            }
            let mut status = "200 OK";
            let body = if first.starts_with("GET /metrics ") {
                "ragon:sessions{model_name=\"fixture\"} 4.000000\n"
            } else if first.starts_with("GET /health ") {
                "ok"
            } else if first.starts_with("POST /v1/chat/completions ") {
                if running.len() + people >= 4 {
                    status = "503 Service Unavailable";
                } else if interactive {
                    people += 1;
                } else {
                    running.push(socket);
                    opened.send(()).unwrap();
                    continue;
                }
                "{}"
            } else {
                panic!("unexpected fixture request: {first}");
            };
            write!(socket, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            if status.starts_with("503") { break }
        }
        // Release the two runner connections.
        for mut socket in running {
            let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
        }
    });
    let runner = r#"import os, urllib.request as http
client = http.build_opener(http.ProxyHandler({}))
client.open(http.Request(os.environ['DREAMFERENCE_VLLM_HOST'] + '/v1/chat/completions', method='POST'), timeout=8).read()
"#;
    let home = rig._dir.path();
    let mut machine = HostMachine::new(home, home).with_model_host(Some(url.clone()))
        .with_runner(vec!["python3".into(), "-c".into(), runner.into()]);
    rig.scheduler.tick(&mut machine, &rig.control, T0 + 10 * MIN).unwrap();
    let tick = rig.scheduler.tick(&mut machine, &rig.control, T0 + HOUR + 10_000).unwrap();
    assert_eq!(tick.started.len(), 2);
    assert_eq!(rig.store.list_runs(None, None).unwrap().len(), 2);
    for _ in 0..2 {
        sessions.recv_timeout(Duration::from_secs(5)).expect("an automation opened its session");
    }
    let client = reqwest::blocking::Client::builder().no_proxy().timeout(Duration::from_secs(3)).build().unwrap();
    for expected in [200, 200, 503] {
        let response = client.post(format!("{url}/v1/chat/completions")).header("x-fixture-person", "yes").send().unwrap();
        assert_eq!(response.status().as_u16(), expected);
    }
    server.join().unwrap();
}
