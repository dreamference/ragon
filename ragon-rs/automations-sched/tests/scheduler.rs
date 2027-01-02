//! The missed-run and admission cases of specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §6.2, with a fake
//! clock and a fake machine, against `ragon-automations@1` (the stand-in, or the real crate under
//! `AGREED_INTERFACE=ragon-rs-automations@1 AGREED_INTERFACE_IMPL=real`).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;

use ragon_automations::{
    AutomationCreate, AutomationFile, AutomationKind, AutomationPatch, AutomationStatus, AutomationStore, RunRecord, RunState, Sidecar,
};
use ragon_automations_sched::api::Api;
use ragon_automations_sched::engine::{Control, Machine, Scheduler, SessionPool, Settings};
use ragon_automations_sched::place::Place;
use tempfile::TempDir;

/// 2026-12-01T00:00:00Z.
const T0: i64 = 1_796_083_200_000;
const MIN: i64 = 60_000;
const HOUR: i64 = 60 * MIN;
const HOURLY: &str = "RRULE:FREQ=HOURLY;INTERVAL=1";

struct Fake {
    timezone: Option<String>,
    running: usize,
    active_automation: Option<&'static str>,
    benchmark: Option<String>,
    model_up: bool,
    project_missing: bool,
    started: Vec<String>,
    started_automations: Vec<String>,
    started_projects: Vec<String>,
    alive: bool,
    /// What the machine's queue of agent runs answers.
    room: Result<bool, String>,
    asked: Vec<String>,
    left: Vec<String>,
    disabled: bool,
    pool: Option<usize>,
    /// The server is up, but its pool may not be asked.
    may_not_ask: bool,
    /// People's sessions open on the node (AU-3).
    people: usize,
    /// The start fails, and from then on nothing can be written in this folder.
    fails_and_blocks: Option<std::path::PathBuf>,
    before_admission: Option<Box<dyn FnOnce()>>,
    before_record: RefCell<Option<Box<dyn FnOnce()>>>,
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
        Self { timezone: None, running: 0, active_automation: None, benchmark: None, model_up: true, project_missing: false, started: Vec::new(), started_automations: Vec::new(), started_projects: Vec::new(), alive: false, room: Ok(true), asked: Vec::new(), left: Vec::new(), disabled: false, pool: Some(3), may_not_ask: false, people: 0, fails_and_blocks: None, before_admission: None, before_record: RefCell::default() }
    }
}

impl Machine for Fake {
    fn local_timezone(&self) -> Option<String> {
        self.timezone.clone()
    }

    fn airgapped(&self, _file: Option<&AutomationFile>) -> bool {
        if let Some(before_record) = self.before_record.borrow_mut().take() {
            before_record();
        }
        true
    }

    fn automations_disabled(&self) -> bool {
        self.disabled
    }
    fn running(&self, night: bool) -> usize {
        if night { 0 } else { self.running }
    }
    fn automation_running(&self, id: &str) -> bool {
        self.running > 0 && self.active_automation.map_or_else(
            || {
                self.started_automations.iter().rev().take(self.running).any(|started| started == id)
                    || (self.started_automations.is_empty() && id == "watch")
            },
            |active| active == id,
        )
    }
    fn benchmark(&self) -> Option<String> {
        self.benchmark.clone()
    }
    fn session_pool(&self) -> SessionPool {
        if self.may_not_ask {
            return SessionPool::MayNotAsk;
        }
        self.pool.map_or(SessionPool::Unanswered, SessionPool::Known)
    }
    fn model_up(&self) -> bool {
        self.model_up
    }
    fn project_problem(&self, file: &AutomationFile) -> Option<String> {
        self.project_missing.then(|| "project not found: /x".to_string()).or_else(|| {
            file.cwds.iter().find(|cwd| !std::path::Path::new(cwd).is_dir())
                .map(|cwd| format!("project not found: {cwd}"))
        })
    }
    fn run_alive(&self, _record: &RunRecord) -> bool {
        self.alive
    }
    fn place(&mut self, run_id: &str) -> Place {
        if let Some(before_admission) = self.before_admission.take() {
            before_admission();
        }
        self.asked.push(run_id.to_string());
        match &self.room {
            Ok(true) => Place::Start,
            Ok(false) => Place::Wait,
            Err(reason) => Place::Unknown(reason.clone()),
        }
    }
    fn leave(&mut self, run_id: &str) {
        self.left.push(run_id.to_string());
    }
    fn start(&mut self, file: &AutomationFile, sidecar: &Sidecar, record: &RunRecord) -> Result<(), String> {
        self.start_project(file, sidecar, record, 0)
    }
    fn start_project(&mut self, file: &AutomationFile, _sidecar: &Sidecar, record: &RunRecord, project_index: usize) -> Result<(), String> {
        self.started_projects.extend(file.cwds.get(project_index).cloned());
        self.started.push(record.run_id.clone());
        self.started_automations.push(file.id.clone());
        if let Some(runs) = &self.fails_and_blocks {
            block_dir(runs);
            return Err("the runner is not installed".to_string());
        }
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
    if kind == AutomationKind::Heartbeat {
        std::fs::write(dir.path().join("config.toml"), "[features]\nchat_heartbeats = true\n").unwrap();
    }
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
    fn try_tick(&mut self, at: i64) -> ragon_automations::Result<ragon_automations_sched::TickReport> {
        self.scheduler.tick(&mut self.machine, &self.control, at)
    }
    /// A new scheduler on the same store, as after a restart of the process.
    fn restart(&mut self) {
        self.scheduler = Scheduler::new(self.store.clone(), Settings::new("box-a", "UTC"));
        self.control = Control::default();
    }
    fn queue_file(&self) -> std::path::PathBuf {
        self.store.sidecars_root().join("queue.json")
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
fn chat_heartbeat_dispatch_requires_opt_in_and_does_not_replay_disabled_ticks() {
    let mut rig = rig_with(AutomationKind::Heartbeat, "RRULE:FREQ=MINUTELY;INTERVAL=5", "UTC", None);
    let config = rig.store.codex_home().join("config.toml");
    std::fs::remove_file(&config).unwrap();
    assert!(rig.control.request_run("watch", "manual-off"));
    rig.tick(T0 + MIN);
    rig.tick(T0 + 5 * MIN);
    assert!(rig.machine.started.is_empty());
    assert_eq!(rig.records().len(), 1);
    assert_eq!(rig.records()[0].skip_reason.as_deref(), Some("chat heartbeats are disabled"));

    std::fs::write(&config, "[features]\nchat_heartbeats = false\n").unwrap();
    rig.tick(T0 + 10 * MIN);
    assert!(rig.machine.started.is_empty());
    assert_eq!(rig.records().len(), 1);

    std::fs::write(config, "[features]\nchat_heartbeats = true\n").unwrap();
    assert!(rig.tick(T0 + 11 * MIN).started.is_empty());
    assert_eq!(rig.tick(T0 + 15 * MIN).started.len(), 1);
    assert_eq!(rig.records().len(), 2);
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
fn newly_due_run_survives_three_minute_clock_step() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 59 * MIN);
    rig.tick(T0 + 62 * MIN);
    assert_eq!(rig.machine.started.len(), 1);
    rig.machine.running = 0;
    let back = T0 + 59 * MIN;
    rig.tick(back);
    create(
        &rig.store,
        "new-watch",
        AutomationKind::Cron,
        "RRULE:FREQ=MINUTELY;INTERVAL=2",
        back,
        None,
    );
    rig.tick(T0 + 61 * MIN);
    let mut scheduled = rig.store.list_runs(None, None).unwrap()
        .into_iter()
        .map(|record| (record.automation_id, record.scheduled_at_ms))
        .collect::<Vec<_>>();
    scheduled.sort();
    assert_eq!(
        scheduled,
        vec![("new-watch".into(), T0 + 61 * MIN), ("watch".into(), T0 + HOUR)]
    );
    assert_eq!(rig.machine.started.len(), 2);
    assert_eq!(rig.store.load_scheduler_state().unwrap().last_tick_ms, Some(T0 + 61 * MIN));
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
fn daily_rule_moves_with_machine_timezone_without_restarting() {
    let mut rig = rig("RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0");
    let day = 24 * HOUR;
    rig.tick(T0 + 8 * HOUR);
    rig.tick(T0 + 9 * HOUR);
    assert_eq!(rig.machine.started.len(), 1);
    rig.machine.running = 0;
    rig.tick(T0 + day + 8 * HOUR);
    assert_eq!(
        rig.store.load_scheduler_state().unwrap().next_due_ms["watch"],
        Some(T0 + day + 9 * HOUR)
    );
    rig.machine.timezone = Some("America/New_York".into());
    rig.tick(T0 + day + 8 * HOUR + MIN);
    assert_eq!(
        rig.store.load_scheduler_state().unwrap().next_due_ms["watch"],
        Some(T0 + day + 14 * HOUR)
    );
    rig.tick(T0 + day + 9 * HOUR);
    assert_eq!(rig.machine.started.len(), 1);
    rig.tick(T0 + day + 14 * HOUR);
    assert_eq!(rig.machine.started.len(), 2);
    let mut times = rig.records().into_iter().map(|run| run.scheduled_at_ms).collect::<Vec<_>>();
    times.sort_unstable();
    assert_eq!(times, [T0 + 9 * HOUR, T0 + day + 14 * HOUR]);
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
fn resume_excludes_occurrence_between_last_paused_tick_and_resume() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    let pause = AutomationPatch { status: Some(AutomationStatus::Paused), ..AutomationPatch::default() };
    rig.store.update("watch", &pause, None, T0 + 20 * MIN).unwrap();
    rig.tick(T0 + 30 * MIN);
    let resume = AutomationPatch { status: Some(AutomationStatus::Active), ..AutomationPatch::default() };
    rig.store.update("watch", &resume, None, T0 + HOUR + MIN).unwrap();
    rig.tick(T0 + HOUR + 2 * MIN);
    assert!(rig.records().is_empty(), "the occurrence while paused must be skipped");
    rig.tick(T0 + 2 * HOUR + MIN);
    let records = rig.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].scheduled_at_ms, T0 + 2 * HOUR);
}

#[test]
fn a_full_file_save_that_resumes_skips_the_occurrence_missed_while_paused() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    let pause = AutomationPatch { status: Some(AutomationStatus::Paused), ..AutomationPatch::default() };
    rig.store.update("watch", &pause, None, T0 + 20 * MIN).unwrap();
    rig.tick(T0 + 30 * MIN);
    let mut file = rig.store.load("watch").unwrap().file.unwrap();
    file.status = AutomationStatus::Active;
    file.updated_at = T0 + HOUR + MIN;
    rig.store.save_file(&file).unwrap();
    let resumed_at = |rig: &Rig| rig.store.load("watch").unwrap().file.unwrap().resumed_at;
    assert_eq!(resumed_at(&rig), Some(T0 + HOUR + MIN));
    rig.tick(T0 + HOUR + 2 * MIN);
    assert!(rig.records().is_empty(), "the occurrence while paused must be skipped");
    // A save of an automation that is already active is no resume.
    file.updated_at = T0 + HOUR + 3 * MIN;
    rig.store.save_file(&file).unwrap();
    assert_eq!(resumed_at(&rig), Some(T0 + HOUR + MIN));
    rig.tick(T0 + 2 * HOUR + MIN);
    let records = rig.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].scheduled_at_ms, T0 + 2 * HOUR);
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
fn standalone_run_now_waits_for_same_automation() {
    let mut rig = rig(HOURLY);
    create(&rig.store, "other", AutomationKind::Cron, HOURLY, T0, None);
    rig.machine.pool = Some(4);

    assert!(rig.control.request_run("watch", "first"));
    rig.tick(T0 + MIN);
    assert_eq!(rig.machine.started, ["first"]);
    rig.machine.active_automation = Some("watch");

    assert!(rig.control.request_run("watch", "second"));
    assert!(rig.control.request_run("other", "different"));
    rig.tick(T0 + 2 * MIN);
    assert_eq!(rig.machine.started, ["first", "different"]);

    rig.machine.active_automation = Some("other");
    rig.machine.running = 1;
    rig.tick(T0 + 3 * MIN);
    assert_eq!(rig.machine.started, ["first", "different", "second"]);
}

#[test]
fn multi_project_firing_runs_each_existing_project_in_order() {
    for second_exists in [true, false] {
        let mut rig = rig(HOURLY);
        let first = rig._dir.path().join("first");
        let second = rig._dir.path().join("second");
        std::fs::create_dir(&first).unwrap();
        if second_exists {
            std::fs::create_dir(&second).unwrap();
        }
        let first = first.to_str().unwrap().to_owned();
        let second = second.to_str().unwrap().to_owned();
        rig.store.update("watch", &AutomationPatch { cwds: Some(vec![first.clone(), second.clone()]), ..Default::default() }, None, T0).unwrap();
        rig.machine.pool = Some(4);
        rig.tick(T0 + MIN);
        rig.tick(T0 + HOUR + 1000);
        assert_eq!(rig.machine.started_projects, [first.clone()], "only the first project may start initially");

        rig.machine.active_automation = Some("watch");
        rig.tick(T0 + HOUR + 2000);
        assert_eq!(rig.machine.started_projects, [first.clone()], "the second waits for the first to finish");

        rig.machine.running = 0;
        rig.tick(T0 + HOUR + 10_000);
        if second_exists {
            assert_eq!(rig.machine.started_projects, [first, second]);
            assert_eq!(rig.records().len(), 2);
        } else {
            assert_eq!(rig.machine.started_projects, [first]);
            assert!(rig.records().iter().any(|record| {
                record.skip_reason.as_deref() == Some(format!("project not found: {second}").as_str())
            }));
        }
    }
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
fn restart_does_not_dispatch_occurrence_already_started_from_saved_queue() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.running = 1;
    rig.tick(T0 + HOUR + 10_000);
    let queue = rig.store.sidecars_root().join("queue.json");
    let before = std::fs::read(&queue).unwrap();
    rig.machine.running = 0;
    rig.tick(T0 + HOUR + 20_000);
    assert_eq!(rig.machine.started.len(), 1);
    // Crash after the run was recorded and launched, before the shorter queue was saved.
    std::fs::write(&queue, before).unwrap();
    let mut again = Scheduler::new(rig.store.clone(), Settings::new("box-a", "UTC"));
    let mut machine = Fake::new();
    machine.alive = true;
    again.tick(&mut machine, &rig.control, T0 + HOUR + 30_000).unwrap();
    assert!(machine.started.is_empty(), "{:?}", machine.started);
    assert_eq!(rig.records().len(), 1);
}

#[test]
fn restart_keeps_a_queued_occurrence_due_when_a_manual_run_was_launched() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    assert!(rig.control.request_run("watch", "run-manual-1"));
    // Run now at the very instant the hour is due: the hour's own run waits behind it.
    rig.tick(T0 + HOUR);
    assert_eq!(rig.machine.started, ["run-manual-1"]);
    let mut again = Scheduler::new(rig.store.clone(), Settings::new("box-a", "UTC"));
    let mut machine = Fake::new();
    machine.alive = true;
    machine.running = 1;
    again.tick(&mut machine, &rig.control, T0 + HOUR + 10_000).unwrap();
    assert!(machine.started.is_empty(), "{:?}", machine.started);
    machine.running = 0;
    again.tick(&mut machine, &rig.control, T0 + HOUR + 20_000).unwrap();
    assert_eq!(machine.started.len(), 1, "the hour's run is still queued");
    assert_ne!(machine.started[0], "run-manual-1");
    assert_eq!(rig.records().len(), 2);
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
fn heartbeat_admission_enforces_five_minute_floor_and_never_catches_up_on_busy_benchmark_or_model_down() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    std::fs::write(
        dir.path().join("config.toml"),
        "[features]\nchat_heartbeats = true\n[automations]\nmax_parallel = 2\nheartbeat_floor_minutes = 1 # clamped to >= 5\n",
    )
    .unwrap();
    let settings = Settings::load(dir.path(), "box-a", "UTC");
    assert_eq!(settings.max_parallel, 2);
    assert_eq!(settings.heartbeat_floor_minutes, 5);

    create(
        &store,
        "hb-fast",
        AutomationKind::Heartbeat,
        "RRULE:FREQ=MINUTELY;INTERVAL=1",
        T0,
        None,
    );
    let mut sched = Scheduler::new(store.clone(), settings);
    let control = Control::default();
    let mut machine = Fake::new();

    // Ticks at +1m, +2m, +3m, +4m do not fire a 1-minute rule because of the 5-minute floor.
    for m in 1..=4 {
        sched.tick(&mut machine, &control, T0 + m * MIN + 5_000).unwrap();
    }
    assert!(machine.started.is_empty());

    // At +5m it fires once.
    sched.tick(&mut machine, &control, T0 + 5 * MIN + 5_000).unwrap();
    assert_eq!(machine.started.len(), 1);
    machine.running = 0;

    // Benchmark at +10m skips with "benchmark running" and NEVER catches up after benchmark clears at +12m.
    machine.benchmark = Some("swe-bench".to_string());
    let bench_tick = sched.tick(&mut machine, &control, T0 + 10 * MIN + 5_000).unwrap();
    assert_eq!(
        bench_tick.skipped,
        vec![("hb-fast".to_string(), "benchmark running".to_string())]
    );
    machine.benchmark = None;
    sched.tick(&mut machine, &control, T0 + 12 * MIN).unwrap();
    assert_eq!(machine.started.len(), 1, "heartbeats never catch up after benchmark");

    // Model down at +15m skips immediately with "model down" (no 30-min wait queue).
    machine.model_up = false;
    let down_tick = sched.tick(&mut machine, &control, T0 + 15 * MIN + 5_000).unwrap();
    assert_eq!(
        down_tick.skipped,
        vec![("hb-fast".to_string(), "model down".to_string())]
    );
    machine.model_up = true;
    sched.tick(&mut machine, &control, T0 + 16 * MIN).unwrap();
    assert_eq!(machine.started.len(), 1, "heartbeats never retry model-down ticks");

    // Node busy (slot full on another thread) at +20m skips immediately with "node busy".
    struct SlotFullOtherThread;
    impl Machine for SlotFullOtherThread {
        fn running(&self, _night: bool) -> usize {
            2
        }
        fn session_pool(&self) -> SessionPool {
            SessionPool::Known(4)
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
        fn start(
            &mut self,
            _file: &AutomationFile,
            _sidecar: &Sidecar,
            _record: &RunRecord,
        ) -> Result<(), String> {
            unreachable!("slot is full")
        }
    }
    let mut busy_machine = SlotFullOtherThread;
    let busy_tick = sched
        .tick(&mut busy_machine, &control, T0 + 20 * MIN + 5_000)
        .unwrap();
    assert_eq!(
        busy_tick.skipped,
        vec![("hb-fast".to_string(), "node busy".to_string())]
    );

    // Wake-up right on an on-time tick (+35m) after missing +25m and +30m records the missed ticks as skipped
    // without catching them up, and fires only the on-time +35m tick.
    let wake_tick = sched.tick(&mut machine, &control, T0 + 35 * MIN + 5_000).unwrap();
    assert_eq!(wake_tick.started.len(), 1);
    assert_eq!(wake_tick.skipped.len(), 1);
    assert!(wake_tick.skipped[0].1.contains("2 due"), "{wake_tick:?}");
}

#[test]
fn heartbeats_never_run_two_at_once_on_same_thread_or_mid_turn_thread() {
    use std::collections::HashSet;

    struct ThreadAwareMachine {
        active_threads: HashSet<String>,
        mid_turn_threads: HashSet<String>,
        started_automations: Vec<String>,
    }

    impl Machine for ThreadAwareMachine {
        fn running(&self, night: bool) -> usize {
            if night { 0 } else { self.active_threads.len() }
        }
        fn session_pool(&self) -> SessionPool {
            SessionPool::Known(4)
        }
        fn automation_running(&self, _id: &str) -> bool {
            false
        }
        fn thread_running(&self, thread_id: &str) -> bool {
            self.active_threads.contains(thread_id)
        }
        fn thread_mid_turn(&self, thread_id: &str) -> bool {
            self.mid_turn_threads.contains(thread_id)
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
        fn start(
            &mut self,
            file: &AutomationFile,
            _sidecar: &Sidecar,
            _record: &RunRecord,
        ) -> Result<(), String> {
            if let Some(tid) = &file.target_thread_id {
                self.active_threads.insert(tid.clone());
            }
            self.started_automations.push(file.id.clone());
            Ok(())
        }
    }

    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    for (id, tid) in [("hb-a", "thread-shared"), ("hb-b", "thread-shared"), ("hb-mid", "thread-busy")] {
        let file = AutomationFile::new(
            AutomationCreate {
                id: Some(id.to_string()),
                kind: AutomationKind::Heartbeat,
                name: id.to_string(),
                prompt: "Check status.".to_string(),
                status: AutomationStatus::Active,
                rrule: "RRULE:FREQ=MINUTELY;INTERVAL=5".to_string(),
                cwds: Vec::new(),
                model: None,
                reasoning_effort: None,
                target_thread_id: Some(tid.to_string()),
                destination: Some("thread".to_string()),
                extra: BTreeMap::new(),
            },
            T0,
        )
        .unwrap();
        store.create(&file, None).unwrap();
    }

    std::fs::write(dir.path().join("config.toml"), "[features]\nchat_heartbeats = true\n").unwrap();
    let mut settings = Settings::new("box-a", "UTC");
    settings.max_parallel = 2;
    let mut sched = Scheduler::new(store, settings);
    let control = Control::default();
    let mut machine = ThreadAwareMachine {
        active_threads: HashSet::new(),
        mid_turn_threads: ["thread-busy".to_string()].into_iter().collect(),
        started_automations: Vec::new(),
    };

    sched.tick(&mut machine, &control, T0 + MIN).unwrap();
    let report = sched.tick(&mut machine, &control, T0 + 5 * MIN + 5_000).unwrap();
    // Even with max_parallel=2, only ONE of (hb-a, hb-b) starts on `thread-shared`; the other skips,
    // and `hb-mid` skips because `thread-busy` is mid-turn.
    assert_eq!(machine.started_automations, vec!["hb-a".to_string()]);
    assert!(
        report
            .skipped
            .contains(&("hb-b".to_string(), "the previous run is still running".to_string())),
        "{report:?}"
    );
    assert!(
        report
            .skipped
            .contains(&("hb-mid".to_string(), "the target thread is mid-turn".to_string())),
        "{report:?}"
    );
}

/// What `launchctl print gui/<uid>` exits with when the account has no screen login session.
const LAUNCHD_NO_GUI_DOMAIN: Option<i32> = Some(125);

/// Whether `launchctl print gui/<uid>` found an active GUI login session (`Ok(true)`), a headless
/// Mac with no `gui/<uid>` domain (`Ok(false)` on exit 125), or an unexpected failure (`Err`).
/// macOS refuses non-root `launchctl bootstrap user/<uid>` and `launchctl load` (exit 5), so a
/// user LaunchAgent can be registered only when `gui/<uid>` exists (tracker #2710).
fn launchd_gui_domain_ready(
    domain: &str,
    success: bool,
    code: Option<i32>,
    stderr: &str,
) -> Result<bool, String> {
    if success {
        return Ok(true);
    }
    if code == LAUNCHD_NO_GUI_DOMAIN {
        return Ok(false);
    }
    Err(format!(
        "launchctl print {domain} failed (code {code:?}): {}",
        stderr.trim()
    ))
}

#[test]
fn launchd_gui_domain_probe_skips_only_when_no_gui_session_exists() {
    assert_eq!(launchd_gui_domain_ready("gui/501", true, Some(0), ""), Ok(true));
    assert_eq!(
        launchd_gui_domain_ready(
            "gui/501",
            false,
            Some(125),
            "Could not print domain: 125: Domain does not support specified action\n",
        ),
        Ok(false),
    );
    for (code, stderr) in [
        (Some(1), "Operation not permitted\n"),
        (Some(5), "Input/output error\n"),
        (Some(113), "Could not find service\n"),
        (None, "terminated by signal\n"),
    ] {
        let err = launchd_gui_domain_ready("gui/501", false, code, stderr).unwrap_err();
        assert!(err.contains("gui/501"), "{err}");
    }
}

/// Pieces of [`macos_launchd_registration_records_one_run`]. Everything lives in a private home and
/// under a launchd label no installation has.
#[cfg(target_os = "macos")]
mod launchd_smoke {
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, TcpListener};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};
    use std::time::{Duration, Instant};

    /// What `launchctl print` exits with for a label that is not loaded.
    const NOT_LOADED: Option<i32> = Some(113);
    /// The stand-in's answer, which only the runner can put in a record.
    pub const ANSWER: &str = "The smoke run is done.";

    /// `ragon app-server` as the runner talks to it: one turn that completes at once.
    const APP_SERVER: &str = r#"#!/bin/sh
say() { printf '%s\n' "$1"; }
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/^{"id":\([0-9][0-9]*\),.*/\1/p')
  test -n "$id" || continue
  case "$line" in
    *'"method":"configRequirements/read"'*) say "{\"id\":$id,\"result\":{\"requirements\":null}}" ;;
    *'"method":"config/read"'*) say "{\"id\":$id,\"result\":{\"config\":{\"sandbox_mode\":\"read-only\"},\"origins\":{}}}" ;;
    *'"method":"thread/start"'*) say "{\"id\":$id,\"result\":{\"thread\":{\"id\":\"smoke\"},\"sandbox\":{\"type\":\"readOnly\"},\"approvalPolicy\":\"never\"}}" ;;
    *'"method":"turn/start"'*)
      say "{\"id\":$id,\"result\":{\"turn\":{\"id\":\"turn\",\"status\":\"inProgress\"}}}"
      say '{"method":"item/completed","params":{"threadId":"smoke","item":{"type":"agentMessage","text":"{ANSWER}"}}}'
      say '{"method":"turn/completed","params":{"threadId":"smoke","turn":{"id":"turn","status":"completed"}}}' ;;
    *) say "{\"id\":$id,\"result\":{}}" ;;
  esac
done
"#;

    fn launchctl(args: &[&str]) -> Output {
        Command::new("/bin/launchctl").args(args).output().unwrap()
    }

    /// One registration in this user's login session. Dropping it, also in a panic, unloads that
    /// label and no other.
    pub struct Job {
        target: String,
    }

    impl Job {
        /// Loads `plist` (kept in the private home, never in `~/Library/LaunchAgents`, so nothing
        /// is left after a logout even when the test process is killed), or returns `None` when
        /// this Mac has no `gui/<uid>` screen login session (headless SSH, tracker #2710).
        pub fn load(label: &str, plist: &Path) -> Option<Job> {
            // SAFETY: getuid has no preconditions and cannot fail.
            let domain = format!("gui/{}", unsafe { libc::getuid() });
            let session = launchctl(&["print", &domain]);
            let stderr = String::from_utf8_lossy(&session.stderr);
            if !super::launchd_gui_domain_ready(
                &domain,
                session.status.success(),
                session.status.code(),
                &stderr,
            )
            .unwrap_or_else(|err| panic!("{err}: {session:?}"))
            {
                eprintln!(
                    "skipped: no {domain} GUI login session on this headless Mac ({})",
                    stderr.trim()
                );
                return None;
            }
            let target = format!("{domain}/{label}");
            assert_eq!(launchctl(&["print", &target]).status.code(), NOT_LOADED, "{target} is already loaded");
            eprintln!("registering {target}; by hand: launchctl bootout {target}");
            let job = Job { target };
            let loaded = launchctl(&["bootstrap", &domain, plist.to_str().unwrap()]);
            assert!(loaded.status.success(), "{loaded:?}");
            Some(job)
        }

        fn unload(&self) -> bool {
            let _ = launchctl(&["bootout", &self.target]);
            let deadline = Instant::now() + Duration::from_secs(15);
            while launchctl(&["print", &self.target]).status.code() != NOT_LOADED {
                if Instant::now() > deadline {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            true
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            let gone = self.unload();
            if !gone {
                eprintln!("{} is still loaded; run: launchctl bootout {}", self.target, self.target);
            }
            assert!(gone || std::thread::panicking(), "the registration was not removed");
        }
    }

    /// The real runner, built from the sibling crate against the real store. Its own folder, so an
    /// export's `.cargo/config.toml` there applies.
    fn build_runner() -> PathBuf {
        let profile_dir = Path::new(env!("CARGO_BIN_EXE_ragon-automations-serve")).parent().unwrap();
        let mut build = Command::new(env!("CARGO"));
        build
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../automations-runner"))
            .args(["build", "--bin", "ragon-automation-run-one", "--target-dir"])
            .arg(profile_dir.parent().unwrap())
            .env("AGREED_INTERFACE", "ragon-rs-automations@1")
            .env("AGREED_INTERFACE_IMPL", "real");
        if profile_dir.ends_with("release") {
            build.arg("--release");
        }
        assert!(build.status().unwrap().success(), "the runner did not build");
        profile_dir.join("ragon-automation-run-one")
    }

    /// Puts the scheduler, the runner and the stand-in `ragon` side by side, as an installation has
    /// them, and returns the scheduler.
    pub fn install(bin: &Path) -> PathBuf {
        std::fs::create_dir(bin).unwrap();
        let serve = bin.join("ragon-automations-serve");
        std::fs::copy(env!("CARGO_BIN_EXE_ragon-automations-serve"), &serve).unwrap();
        std::fs::copy(build_runner(), bin.join("ragon-automation-run-one")).unwrap();
        let ragon = bin.join("ragon");
        std::fs::write(&ragon, APP_SERVER.replace("{ANSWER}", ANSWER)).unwrap();
        std::fs::set_permissions(&ragon, std::fs::Permissions::from_mode(0o755)).unwrap();
        serve
    }

    /// A model server that answers every request, so the run does not wait for a real one.
    pub fn model() -> String {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = stream.read(&mut [0; 4096]);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 18\r\nConnection: close\r\n\r\n{\"session_pool\":3}");
            }
        });
        address
    }
}

/// The agent `ragon automations enable` writes, registered with the real launchd: the scheduler it
/// starts fires an every-minute automation and the real runner records the run (tracker #294).
/// Only the label differs, and `ragon app-server` and the model are stand-ins. On a headless SSH
/// Mac with no `gui/<uid>` screen session, it checks the runner build, plist and store setup and
/// skips the `gui/<uid>` bootstrap cleanly (tracker #2710).
///
/// It turns red when the registration breaks (drop the `CODEX_HOME` pair from `PLIST_TEMPLATE` in
/// src/service.rs) and when the runner does (drop `.arg(&record.run_id)` in `HostMachine::start`,
/// src/host.rs).
#[cfg(target_os = "macos")]
#[test]
fn macos_launchd_registration_records_one_run() {
    use ragon_automations_sched::serve::now_ms;
    use ragon_automations_sched::service::{LAUNCHD_LABEL, ServiceSpec, launchd_agent_plist};
    use std::time::{Duration, Instant};

    // Declared before the job, so the folder outlives the registration.
    let home = TempDir::new().unwrap();
    let path = |name: &str| home.path().join(name).to_str().unwrap().to_owned();
    let serve = launchd_smoke::install(&home.path().join("bin"));
    // Not `<home>/.ragon`, the default: the store is found only through the registration.
    let store = AutomationStore::new(path("store"));
    for folder in ["project", "logs", "store"] {
        std::fs::create_dir(path(folder)).unwrap();
    }

    let label = format!("ai.dreamference.test.automations-smoke-{}", std::process::id());
    let plist = launchd_agent_plist(&ServiceSpec {
        // `env` gives the scheduler the stand-in model and keeps the session's own overrides out.
        program: "/usr/bin/env".into(),
        args: [
            "-u", "RAGON_BIN", "-u", "RAGON_AUTOMATIONS_NODE", "-u", "RAGON_APP_SERVER_SOCKET",
            &format!("DREAMFERENCE_VLLM_HOST={}", launchd_smoke::model()),
            serve.to_str().unwrap(),
        ]
        .map(String::from)
        .to_vec(),
        codex_home: path("store"),
        home: home.path().to_str().unwrap().to_owned(),
        account: None,
        log_dir: path("logs"),
    });
    let product = format!("<string>{LAUNCHD_LABEL}</string>");
    assert_eq!(plist.matches(&product).count(), 1, "{plist}");
    let plist = plist.replace(&product, &format!("<string>{label}</string>"));
    std::fs::write(path("smoke.plist"), &plist).unwrap();
    let lint = std::process::Command::new("/usr/bin/plutil")
        .args(["-lint", "-s", &path("smoke.plist")])
        .output()
        .unwrap();
    assert!(lint.status.success(), "{lint:?}\n{plist}");

    let created_ms = now_ms();
    let file = AutomationFile::new(
        AutomationCreate {
            id: Some("smoke".to_string()),
            kind: AutomationKind::Cron,
            name: "smoke".to_string(),
            prompt: "Say that the smoke run is done.".to_string(),
            status: AutomationStatus::Active,
            rrule: "RRULE:FREQ=MINUTELY;INTERVAL=1".to_string(),
            cwds: vec![path("project")],
            model: None,
            reasoning_effort: None,
            target_thread_id: None,
            destination: None,
            extra: BTreeMap::new(),
        },
        created_ms,
    )
    .unwrap();
    store.create(&file, None).unwrap();

    let Some(job) = launchd_smoke::Job::load(&label, &home.path().join("smoke.plist")) else {
        return;
    };
    // The first due time is at most a minute away; the rest is for a slow machine.
    let deadline = Instant::now() + Duration::from_secs(150);
    let runs = loop {
        // A record that is being replaced reads as an error; the next look has it.
        let runs = store.list_runs(Some("smoke"), None).unwrap_or_default();
        if runs.iter().any(|run| run.ended_at_ms.is_some()) || Instant::now() > deadline {
            break runs;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    drop(job);

    let log = std::fs::read_to_string(path("logs/ragon-automations.err.log")).unwrap_or_default();
    assert_eq!(runs.len(), 1, "{runs:?}\nscheduler log:\n{log}");
    assert_eq!(runs[0].state, RunState::Done, "{runs:?}\nscheduler log:\n{log}");
    assert_eq!(runs[0].final_message.as_deref(), Some(launchd_smoke::ANSWER), "{runs:?}");
    assert!(runs[0].scheduled_at_ms > created_ms, "the schedule started it: {runs:?}");
}

/// Pieces of [`windows_service_registration_records_one_run`]. Everything lives in a private home
/// and under a service name no installation has.
#[cfg(windows)]
mod service_smoke {
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, TcpListener};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};
    use std::time::{Duration, Instant};

    use ragon_automations_sched::service::{ServiceSpec, WINDOWS_SERVICE_NAME, windows_service_commands};

    /// What `sc.exe query` exits with for a service that does not exist.
    const NO_SUCH_SERVICE: Option<i32> = Some(1060);
    /// The stand-in's answer, which only the runner can put in a record.
    pub const ANSWER: &str = "The smoke run is done.";

    /// `ragon app-server` as the runner talks to it: one turn that completes at once, on a machine
    /// whose sandbox is set up.
    const APP_SERVER: &str = r##"
use std::io::BufRead;

fn main() {
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let Some(id) = line.strip_prefix("{\"id\":").and_then(|rest| rest.split(',').next()) else { continue };
        let asks = |method: &str| line.contains(&format!("\"method\":\"{method}\""));
        let result = if asks("configRequirements/read") {
            r#"{"requirements":null}"#
        } else if asks("config/read") {
            r#"{"config":{"sandbox_mode":"read-only","windows":{"sandbox":"elevated"}},"origins":{}}"#
        } else if asks("windowsSandbox/readiness") {
            r#"{"status":"ready"}"#
        } else if asks("thread/start") {
            r#"{"thread":{"id":"smoke"},"sandbox":{"type":"readOnly"},"approvalPolicy":"never"}"#
        } else if asks("turn/start") {
            r#"{"turn":{"id":"turn","status":"inProgress"}}"#
        } else {
            "{}"
        };
        println!("{{\"id\":{id},\"result\":{result}}}");
        if asks("turn/start") {
            println!(r#"{{"method":"item/completed","params":{{"threadId":"smoke","item":{{"type":"agentMessage","text":"ANSWER"}}}}}}"#);
            println!(r#"{{"method":"turn/completed","params":{{"threadId":"smoke","turn":{{"id":"turn","status":"completed"}}}}}}"#);
        }
    }
}
"##;

    fn run(program: &str, args: &[&str]) -> Output {
        Command::new(program).args(args).output().unwrap()
    }

    fn done(program: &str, args: &[&str]) {
        let output = run(program, args);
        assert!(output.status.success(), "{program} {args:?}: {output:?}");
    }

    /// One registered service. Dropping it, also in a panic, stops and deletes that service and no
    /// other.
    pub struct Service {
        name: String,
    }

    impl Service {
        /// Registers what `windows_service_commands` says, under a name of the test's own, and
        /// starts it. Its virtual account needs no password, is no administrator and goes with it.
        pub fn start(mut spec: ServiceSpec, model: &str) -> Service {
            let name = format!("RagonAutomationsSmoke{}", std::process::id());
            let account = format!(r"NT SERVICE\{name}");
            spec.account = Some(account.clone());
            assert_eq!(run("sc.exe", &["query", &name]).status.code(), NO_SUCH_SERVICE, "{name} exists already");
            eprintln!("registering {name}; by hand: sc.exe stop {name} & sc.exe delete {name}");
            let service = Service { name };
            let name = service.name.as_str();
            for command in windows_service_commands(&spec).unwrap() {
                assert_eq!(command[1], WINDOWS_SERVICE_NAME, "{command:?}");
                // Two services may not share the name a person sees either.
                let command: Vec<&str> = command
                    .iter()
                    .map(|word| if word == WINDOWS_SERVICE_NAME || word == "Ragon automations" { name } else { word })
                    .collect();
                done("sc.exe", &command);
            }
            // The installer's part: the account may use the folder that holds the store.
            done("icacls.exe", &[&spec.home, "/grant", &format!("{account}:(OI)(CI)F"), "/Q"]);
            // The service gets no environment of this process, so its own names the stand-in model.
            let key = format!(r"HKLM\SYSTEM\CurrentControlSet\Services\{name}");
            let model = format!("DREAMFERENCE_VLLM_HOST={model}");
            done("reg.exe", &["add", &key, "/v", "Environment", "/t", "REG_MULTI_SZ", "/d", &model, "/f"]);
            done("sc.exe", &["start", name]);
            service
        }

        /// What the service manager says of it, for a failure's message.
        pub fn state(&self) -> String {
            String::from_utf8_lossy(&run("sc.exe", &["queryex", &self.name]).stdout).into_owned()
        }

        fn remove(&self) -> bool {
            // Deleted first, so that no restart after a failure can bring it back.
            let _ = run("sc.exe", &["delete", &self.name]);
            let _ = run("sc.exe", &["stop", &self.name]);
            let deadline = Instant::now() + Duration::from_secs(30);
            while run("sc.exe", &["query", &self.name]).status.code() != NO_SUCH_SERVICE {
                if Instant::now() > deadline {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            true
        }
    }

    impl Drop for Service {
        fn drop(&mut self) {
            let gone = self.remove();
            if !gone {
                eprintln!("{0} is still there; run: sc.exe stop {0} & sc.exe delete {0}", self.name);
            }
            assert!(gone || std::thread::panicking(), "the registration was not removed");
        }
    }

    /// The real runner, built from the sibling crate against the real store.
    fn build_runner() -> PathBuf {
        let profile_dir = Path::new(env!("CARGO_BIN_EXE_ragon-automations-serve")).parent().unwrap();
        let mut build = Command::new(env!("CARGO"));
        build
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../automations-runner"))
            .args(["build", "--bin", "ragon-automation-run-one", "--target-dir"])
            .arg(profile_dir.parent().unwrap());
        if profile_dir.ends_with("release") {
            build.arg("--release");
        }
        assert!(build.status().unwrap().success(), "the runner did not build");
        profile_dir.join("ragon-automation-run-one.exe")
    }

    /// Puts the scheduler, the runner and the stand-in `ragon.exe` side by side, as an installation
    /// has them, and returns the scheduler.
    pub fn install(bin: &Path) -> PathBuf {
        std::fs::create_dir(bin).unwrap();
        let serve = bin.join("ragon-automations-serve.exe");
        std::fs::copy(env!("CARGO_BIN_EXE_ragon-automations-serve"), &serve).unwrap();
        std::fs::copy(build_runner(), bin.join("ragon-automation-run-one.exe")).unwrap();
        let source = bin.with_file_name("ragon.rs");
        std::fs::write(&source, APP_SERVER.replace("ANSWER", ANSWER)).unwrap();
        let built = Command::new("rustc").args(["--edition", "2024", "-o"]).arg(bin.join("ragon.exe")).arg(&source).output().unwrap();
        assert!(built.status.success(), "{built:?}");
        serve
    }

    /// A model server that answers every request, so the run does not wait for a real one.
    pub fn model() -> String {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = stream.read(&mut [0; 4096]);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 18\r\nConnection: close\r\n\r\n{\"session_pool\":3}");
            }
        });
        address
    }
}

/// The commands of `windows_service_commands`, carried out on the real service manager: the
/// scheduler it starts fires an every-minute automation and the real runner records the run
/// (tracker #1017, #295). Only the service's names differ, and `ragon app-server` and the model are
/// stand-ins.
///
/// It turns red when the registration breaks (drop the `--service` word from the command line in
/// src/service.rs) and when the runner does (drop `.arg(&record.run_id)` in `HostMachine::start`,
/// src/host.rs).
#[cfg(windows)]
#[test]
#[ignore = "registers a Windows service, which takes an administrator; windows.yml runs it by name"]
fn windows_service_registration_records_one_run() {
    use ragon_automations_sched::serve::now_ms;
    use ragon_automations_sched::service::ServiceSpec;
    use std::time::{Duration, Instant};

    // Declared before the service, so the folder outlives the registration. The space is for the
    // quoting of the command line.
    let root = TempDir::with_prefix("ragon smoke ").unwrap();
    let path = |name: &str| root.path().join(name).to_str().unwrap().to_owned();
    let serve = service_smoke::install(&root.path().join("bin"));
    // Not `<home>\.ragon`, the default: the store is found only through the registration.
    let store = AutomationStore::new(path("store"));
    for folder in ["project", "store"] {
        std::fs::create_dir(path(folder)).unwrap();
    }
    std::fs::write(path(r"store\config.toml"), "[features]\nautomations_wave2 = true\n").unwrap();

    let created_ms = now_ms();
    let file = AutomationFile::new(
        AutomationCreate {
            id: Some("smoke".to_string()),
            kind: AutomationKind::Cron,
            name: "smoke".to_string(),
            prompt: "Say that the smoke run is done.".to_string(),
            status: AutomationStatus::Active,
            rrule: "RRULE:FREQ=MINUTELY;INTERVAL=1".to_string(),
            cwds: vec![path("project")],
            model: None,
            reasoning_effort: None,
            target_thread_id: None,
            destination: None,
            extra: BTreeMap::new(),
        },
        created_ms,
    )
    .unwrap();
    store.create(&file, None).unwrap();

    let service = service_smoke::Service::start(
        ServiceSpec {
            program: serve.to_str().unwrap().to_owned(),
            args: Vec::new(),
            codex_home: path("store"),
            home: root.path().to_str().unwrap().to_owned(),
            account: None,
            log_dir: String::new(),
        },
        &service_smoke::model(),
    );
    // The first due time is at most a minute away; the rest is for a slow machine.
    let deadline = Instant::now() + Duration::from_secs(150);
    let runs = loop {
        // A record that is being replaced reads as an error; the next look has it.
        let runs = store.list_runs(Some("smoke"), None).unwrap_or_default();
        if runs.iter().any(|run| run.ended_at_ms.is_some()) || Instant::now() > deadline {
            break runs;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let state = service.state();
    drop(service);

    assert_eq!(runs.len(), 1, "{runs:?}\n{state}");
    assert_eq!(runs[0].state, RunState::Done, "{runs:?}\n{state}");
    assert_eq!(runs[0].final_message.as_deref(), Some(service_smoke::ANSWER), "{runs:?}");
    assert!(runs[0].scheduled_at_ms > created_ms, "the schedule started it: {runs:?}");
}

#[test]
fn a_run_over_the_machines_cap_waits_under_one_id_and_starts_when_a_place_is_free() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.room = Ok(false);
    let due = T0 + HOUR;
    let report = rig.tick(due);
    assert!(report.next_wake_ms <= due + 5_000);
    assert!(rig.machine.started.is_empty() && rig.records().is_empty(), "it waits and has no record yet");
    rig.tick(due + 5_000);
    assert_eq!(rig.machine.asked.len(), 1, "it asks every 15 seconds");
    rig.tick(due + 15_000);
    rig.machine.room = Ok(true);
    rig.tick(due + 30_000);
    assert_eq!(rig.machine.asked.len(), 3);
    assert_eq!(rig.machine.started, vec![rig.machine.asked[0].clone()], "one id from the first question on");
    assert!(rig.machine.asked.iter().all(|id| *id == rig.machine.asked[0]));
    assert!(rig.machine.left.is_empty(), "a started run keeps its place");
}

#[test]
fn a_run_keeps_its_place_over_a_restart_of_the_scheduler() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.room = Ok(false);
    rig.tick(T0 + HOUR);
    rig.scheduler = Scheduler::new(rig.store.clone(), Settings::new("box-a", "UTC"));
    rig.machine.room = Ok(true);
    rig.tick(T0 + HOUR + MIN);
    assert_eq!(rig.machine.started, vec![rig.machine.asked[0].clone()]);
}

#[test]
fn a_run_that_waited_too_long_is_skipped_and_gives_up_its_turn() {
    for (room, reason) in [(Ok(false), "node busy"), (Err("no answer".to_string()), "no answer")] {
        let mut rig = rig(HOURLY);
        rig.tick(T0 + 10 * MIN);
        rig.machine.room = room;
        for minute in 60..=90 {
            rig.tick(T0 + minute * MIN);
        }
        assert!(rig.machine.started.is_empty(), "without an answer nothing starts");
        assert_eq!(rig.records()[0].skip_reason.as_deref(), Some(reason));
        assert_eq!(rig.machine.left, vec![rig.machine.asked[0].clone()]);
    }
}

#[test]
fn a_heartbeat_without_a_place_is_skipped_at_once() {
    let mut rig = rig_with(AutomationKind::Heartbeat, HOURLY, "UTC", None);
    rig.tick(T0 + 10 * MIN);
    rig.machine.room = Ok(false);
    rig.tick(T0 + HOUR);
    assert_eq!(rig.records()[0].skip_reason.as_deref(), Some("node busy"));
    assert_eq!(rig.machine.left, rig.machine.asked);
}

#[test]
fn a_night_run_does_not_ask_for_a_place() {
    // Night Shift has its own lanes; its memory check counts the queue's runs.
    let sidecar = Sidecar { kind: Some(ragon_automations::SidecarKind::Night), role: Some(ragon_automations::NightRole::Template), ..Sidecar::default() };
    let mut rig = rig_with(AutomationKind::Cron, HOURLY, "UTC", Some(sidecar));
    rig.tick(T0 + 10 * MIN);
    rig.machine.room = Ok(false);
    rig.tick(T0 + HOUR);
    assert_eq!(rig.machine.started.len(), 1);
    assert!(rig.machine.asked.is_empty());
}

#[test]
fn a_paused_automation_gives_up_its_turn() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.room = Ok(false);
    rig.tick(T0 + HOUR);
    let paused = AutomationPatch { status: Some(AutomationStatus::Paused), ..AutomationPatch::default() };
    rig.store.update("watch", &paused, None, T0 + HOUR + 1).unwrap();
    rig.tick(T0 + HOUR + MIN);
    assert_eq!(rig.machine.left, rig.machine.asked);
    assert!(rig.machine.started.is_empty());
}

#[test]
fn requirements_disabling_automations_keep_the_scheduler_silent_and_write_no_record() {
    // Spec §1 row 2: under `in_app_local_automation = false` nothing is scheduled. Every condition
    // that would otherwise write a skip (model down, benchmark) is set, so a record would show.
    let mut rig = rig(HOURLY);
    rig.machine.disabled = true;
    rig.machine.model_up = false;
    rig.machine.benchmark = Some("night benchmark".to_string());
    rig.control.request_run("watch", "r-manual");
    for hour in 1..=6 {
        let report = rig.tick(T0 + hour * HOUR + 5 * MIN);
        assert!(report.started.is_empty() && report.skipped.is_empty() && report.errors.is_empty());
        assert_eq!((report.missed, report.interrupted), (0, 0));
    }
    assert!(rig.machine.started.is_empty());
    assert!(rig.records().is_empty(), "no run record, not even a skipped one");
    assert_eq!(rig.count(RunState::Skipped), 0);
    assert!(rig.control.take_requested().is_empty(), "the manual request was dropped, not queued");

    // Lifting the requirement does not catch up the hours spent off.
    rig.machine.disabled = false;
    rig.machine.model_up = true;
    rig.machine.benchmark = None;
    rig.tick(T0 + 6 * HOUR + 10 * MIN);
    assert!(rig.machine.started.is_empty() && rig.records().is_empty());
    rig.tick(T0 + 7 * HOUR + 5 * MIN);
    assert_eq!(rig.machine.started.len(), 1);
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
    assert!(rig.machine.open_person_session(), "the first person's session opens");
    assert!(rig.machine.open_person_session(), "the second person's session opens");
    assert!(!rig.machine.open_person_session(), "the pool is full, the third waits");
    rig.machine.people = 0;
    let all = rig.store.list_runs(None, None).unwrap();
    assert_eq!(all.len(), 2, "the other three wait in the queue, not skipped");
    assert!(all.iter().all(|r| r.state != RunState::Skipped));
    rig.machine.running = 1;
    rig.tick(T0 + HOUR + 5 * MIN);
    assert_eq!(rig.machine.started.len(), 3);
    assert_eq!(rig.machine.running, 2);
}

#[test]
fn a_pool_of_two_or_less_allows_no_automation_and_a_pool_that_grows_starts_the_waiting_run() {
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
fn an_unknown_pool_starts_nothing_and_a_run_that_waits_too_long_is_skipped_with_that_reason() {
    let mut rig = rig(HOURLY);
    rig.machine.pool = None;
    rig.tick(T0 + 10 * MIN);
    rig.tick(T0 + HOUR + 10_000);
    assert!(rig.machine.started.is_empty(), "capacity unknown fails closed");
    let skipped = rig.tick(T0 + HOUR + 40 * MIN).skipped;
    assert!(rig.machine.started.is_empty());
    assert_eq!(rig.count(RunState::Skipped), 1, "a heartbeat-free run gives up after the slot wait");
    assert_eq!(skipped[0].1, ragon_automations_sched::engine::REASON_POOL_UNANSWERED);
}

#[test]
fn a_run_held_by_the_gate_for_hours_is_not_skipped_and_runs_once_after_it_opens() {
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

/// The reason of a "run now" that a benchmark refused.
const MANUAL_REFUSED: &str = "benchmark running: run now refused";

#[test]
fn run_now_during_a_benchmark_is_refused_and_never_caught_up() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.benchmark = Some("a SWE-bench run".to_string());
    rig.control.request_run("watch", "run-manual-1");
    rig.tick(T0 + 20 * MIN);
    assert!(rig.machine.started.is_empty(), "a run started while a benchmark held the GPU");
    let refused = rig.store.find_run("run-manual-1").unwrap();
    assert_eq!((refused.state, refused.skip_reason.as_deref()), (RunState::Skipped, Some(MANUAL_REFUSED)));
    rig.scheduler = Scheduler::new(rig.store.clone(), Settings::new("box-a", "UTC"));
    rig.machine.benchmark = None;
    rig.tick(T0 + 30 * MIN);
    assert!(rig.machine.started.is_empty(), "the refused run started after the benchmark");
}

/// One tick with the clock a year ahead (a dead clock battery, a bad time server), then the right time.
#[test]
fn a_clock_that_was_ahead_and_is_corrected_does_not_stop_the_schedule() {
    for days_ahead in [3, 400] {
        let mut rig = rig(HOURLY);
        rig.tick(T0 + 10 * MIN);
        rig.tick(T0 + days_ahead * 24 * HOUR);
        let before = rig.machine.started.len();
        let right = T0 + 2 * 24 * HOUR;
        let mut errors = Vec::new();
        for hour in 1..=6 {
            rig.machine.running = 0;
            errors.extend(rig.tick(right + hour * HOUR + MIN).errors);
        }
        assert_eq!(rig.machine.started.len() - before, 5, "one run for each hour after the correction: {errors:?}");
        assert!(errors.iter().any(|text| text.contains("clock went back")), "{errors:?}");
        // The right time is what the next start of the scheduler goes on from.
        rig.scheduler = Scheduler::new(rig.store.clone(), Settings::new("box-a", "UTC"));
        rig.machine.running = 0;
        rig.tick(right + 7 * HOUR + MIN);
        assert_eq!(rig.machine.started.len() - before, 6, "{days_ahead} days ahead");
    }
}

#[test]
fn a_damaged_scheduler_file_is_reported_and_the_time_off_is_still_seen() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.tick(T0 + HOUR + MIN);
    std::fs::write(rig.store.scheduler_state_path(), b"{ not json").unwrap();
    let mut again = Scheduler::new(rig.store.clone(), Settings::new("box-a", "UTC"));
    let mut machine = Fake::new();
    let report = again.tick(&mut machine, &rig.control, T0 + 5 * HOUR + 30 * MIN).unwrap();
    assert!(report.errors.iter().any(|text| text.contains("scheduler.json")), "{:?}", report.errors);
    assert_eq!((report.missed, machine.started.len()), (3, 1), "02:00-04:00 are missed, 05:00 is caught up");
}

#[test]
fn a_month_off_writes_a_bounded_number_of_records() {
    let mut rig = rig("RRULE:FREQ=MINUTELY;INTERVAL=1");
    rig.tick(T0 + MIN / 2);
    let report = rig.tick(T0 + 30 * 24 * HOUR);
    assert_eq!(report.missed + 1, 30 * 24 * 60, "every time is accounted for");
    let records = rig.records();
    assert_eq!(records.len(), 100 + 2, "100 missed, one for all before them, one run");
    let earlier: Vec<_> = records.iter().filter_map(|record| record.error.as_deref()).collect();
    assert_eq!(earlier, ["43099 earlier times missed"]);
}

/// A "run now" the API has accepted under an id always leaves a record under it.
#[test]
fn a_run_now_that_can_no_longer_run_leaves_a_record() {
    let foreign = Sidecar { node: Some("box-b".into()), ..Sidecar::default() };
    let mut other = rig_with(AutomationKind::Cron, HOURLY, "UTC", Some(foreign));
    other.control.request_run("watch", "manual-foreign");
    other.tick(T0 + 10 * MIN);
    assert!(other.machine.started.is_empty());
    let run = other.store.find_run("manual-foreign").expect("a record of the run");
    assert_eq!((run.state, run.skip_reason.as_deref()), (RunState::Skipped, Some("this automation runs on another machine")));

    let mut broken = rig(HOURLY);
    broken.control.request_run("watch", "manual-broken");
    let path = broken.store.automation_toml_path("watch");
    let text = std::fs::read_to_string(&path).unwrap().replace(HOURLY, "RRULE:nonsense");
    std::fs::write(path, text).unwrap();
    broken.tick(T0 + 10 * MIN);
    let run = broken.store.find_run("manual-broken").expect("a record of the run");
    assert!(run.skip_reason.as_deref().is_some_and(|reason| reason.starts_with("invalid file")), "{:?}", run.skip_reason);
}

/// ... and one whose automation is gone does not cost the runs queued beside it.
#[test]
fn a_run_now_of_a_deleted_automation_is_reported_and_the_others_go_on() {
    let mut rig = rig(HOURLY);
    rig.control.request_run("never-there", "manual-gone");
    rig.control.request_run("watch", "manual-ok");
    let report = rig.tick(T0 + 10 * MIN);
    assert_eq!(rig.machine.started, ["manual-ok"]);
    assert!(report.errors.iter().any(|text| text.contains("never-there")) || rig.store.find_run("manual-gone").is_ok(), "{:?}", report.errors);
}

#[test]
fn runs_held_by_the_gate_all_run_after_it_opens_and_none_is_skipped_busy() {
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
    use ragon_automations_sched::host::{HostMachine, ModelHost};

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
        for mut socket in running {
            let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
        }
    });
    let runner = r#"import os, urllib.request as http
client = http.build_opener(http.ProxyHandler({}))
client.open(http.Request(os.environ['DREAMFERENCE_VLLM_HOST'] + '/v1/chat/completions', method='POST'), timeout=8).read()
"#;
    let home = rig._dir.path();
    let mut machine = HostMachine::new(home, home)
        .with_model_host(Some(ModelHost { url: url.clone(), saved: false }))
        .with_runner(vec!["python3".into(), "-c".into(), runner.into()])
        .with_search_path("");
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

/// A status and a body, or `None` for a connection that closes without an answer.
#[cfg(unix)]
type Answer = Option<(u16, &'static str)>;

/// A stand-in model server: what `GET /health` and `GET /metrics` answer now. It serves until the test
/// process ends.
#[cfg(unix)]
struct ModelStandIn {
    url: String,
    answers: std::sync::Arc<std::sync::Mutex<(Answer, Answer)>>,
}

#[cfg(unix)]
impl ModelStandIn {
    fn new(health: Answer, metrics: Answer) -> Self {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let answers = std::sync::Arc::new(std::sync::Mutex::new((health, metrics)));
        let shared = answers.clone();
        std::thread::spawn(move || {
            for mut socket in listener.incoming().flatten() {
                let _ = socket.set_read_timeout(Some(std::time::Duration::from_secs(3)));
                let mut lines = BufReader::new(socket.try_clone().unwrap()).lines().map_while(Result::ok);
                let first = lines.next().unwrap_or_default();
                let _ = lines.take_while(|line| !line.is_empty()).count();
                let (health, metrics) = *shared.lock().unwrap();
                let answer = if first.starts_with("GET /health ") { health } else { metrics };
                if let Some((status, body)) = answer {
                    let _ = write!(socket, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                }
            }
        });
        Self { url, answers }
    }

    /// This machine's scheduler side, following the stand-in, with a runner that stays until it is killed.
    fn machine(&self, home: &std::path::Path) -> ragon_automations_sched::host::HostMachine {
        use ragon_automations_sched::host::{HostMachine, ModelHost};
        HostMachine::new(home, home)
            .with_model_host(Some(ModelHost { url: self.url.clone(), saved: false }))
            .with_session_pool(None)
            .with_runner(vec!["/bin/sh".into(), "-c".into(), "sleep 5".into()])
            .with_search_path("")
    }
}

/// Three hourly automations and a scheduler with this `max_parallel`.
#[cfg(unix)]
fn three_due(max_parallel: usize) -> Rig {
    let mut rig = rig(HOURLY);
    for id in ["second", "third"] {
        create(&rig.store, id, AutomationKind::Cron, HOURLY, T0, None);
    }
    let mut settings = Settings::new("box-a", "UTC");
    settings.max_parallel = max_parallel;
    rig.scheduler = Scheduler::new(rig.store.clone(), settings);
    rig
}

/// The reasons in the inbox: what is on a record that is not archived.
fn inbox_reasons(rig: &Rig) -> Vec<String> {
    rig.store.list_runs(None, None).unwrap().into_iter().filter(|r| !r.archived).filter_map(|r| r.skip_reason).collect()
}

#[cfg(unix)]
#[test]
fn a_pool_the_engine_reports_is_the_limit_and_max_parallel_is_not() {
    let server = ModelStandIn::new(Some((200, "ok")), Some((200, "sglang:num_running_reqs 0\nragon:sessions 5\n")));
    let mut rig = three_due(1);
    let mut machine = server.machine(rig._dir.path());
    rig.scheduler.tick(&mut machine, &rig.control, T0 + 10 * MIN).unwrap();
    let tick = rig.scheduler.tick(&mut machine, &rig.control, T0 + HOUR + 10_000).unwrap();
    assert_eq!(tick.started.len(), 3, "a pool of five less two for people");
    assert_eq!(inbox_reasons(&rig), Vec::<String>::new());
}

#[cfg(unix)]
#[test]
fn an_engine_that_never_reports_a_pool_runs_under_max_parallel() {
    for (engine, health, metrics) in [
        ("SGLang", "", (200, "sglang:num_running_reqs{model_name=\"m\"} 0.0\n")),
        ("SGLang before its first request", "", (200, "")),
        ("SGLang without --enable-metrics", "", (404, "{\"detail\":\"Not Found\"}")),
        ("vLLM", "", (200, "# TYPE vllm:num_requests_running gauge\nvllm:num_requests_running{engine=\"0\"} 0.0\n")),
        ("vLLM behind a proxy that says ok", "ok", (200, "vllm:num_requests_running{engine=\"0\"} 0.0\n")),
    ] {
        for max_parallel in [1, 2] {
            let server = ModelStandIn::new(Some((200, health)), Some(metrics));
            let mut rig = three_due(max_parallel);
            let mut machine = server.machine(rig._dir.path());
            rig.scheduler.tick(&mut machine, &rig.control, T0 + 10 * MIN).unwrap();
            let tick = rig.scheduler.tick(&mut machine, &rig.control, T0 + HOUR + 10_000).unwrap();
            assert_eq!(tick.started.len(), max_parallel, "{engine}, max_parallel = {max_parallel}");
        }
    }
}

/// Tracker #2514: an external server has no Ragon pool to tell, which is not a Ragon that did not answer.
#[cfg(unix)]
#[test]
fn an_external_server_without_a_pool_runs_under_max_parallel() {
    let ok = r#"{"status":"ok"}"#;
    let unsupported = r#"{"error":{"code":501,"message":"This server does not support metrics endpoint."}}"#;
    let unexpected = r#"{"error":"Unexpected endpoint or method. (GET /health)"}"#;
    let series = "# TYPE llamacpp:requests_processing gauge\nllamacpp:requests_processing 0\n";
    let mut waiting = Vec::new();
    for (engine, health, metrics) in [
        ("no /health (Ollama)", (404, "404 page not found"), (404, "404 page not found")),
        ("llama.cpp without --metrics", (200, ok), (501, unsupported)),
        ("status ok and no /metrics", (200, ok), (404, "{}")),
        ("llama.cpp with --metrics", (200, ok), (200, series)),
        ("llama.cpp behind a proxy that says ok", (200, "ok"), (200, series)),
        ("a 200 for every unknown route (LM Studio)", (200, unexpected), (200, unexpected)),
    ] {
        for max_parallel in [1, 2] {
            let server = ModelStandIn::new(Some(health), Some(metrics));
            let mut rig = three_due(max_parallel);
            let mut machine = server.machine(rig._dir.path());
            rig.scheduler.tick(&mut machine, &rig.control, T0 + 10 * MIN).unwrap();
            let tick = rig.scheduler.tick(&mut machine, &rig.control, T0 + HOUR + 10_000).unwrap();
            if tick.started.len() != max_parallel {
                waiting.push(format!("{engine}, max_parallel = {max_parallel}: {} started", tick.started.len()));
            }
        }
    }
    assert!(waiting.is_empty(), "{waiting:#?}");
}

/// Tracker #2471: the server counts as up, and only a run's own `ragon` has the token it wants.
#[cfg(unix)]
#[test]
fn a_gate_that_wants_a_token_before_it_tells_its_sessions_leaves_max_parallel_as_the_limit() {
    let refused = Some((401, "{\"error\":{\"message\":\"Sign in\"}}"));
    for health in [refused, Some((403, "")), Some((200, "ok")), Some((200, ""))] {
        for max_parallel in [1, 2] {
            let server = ModelStandIn::new(health, refused);
            let mut rig = three_due(max_parallel);
            let mut machine = server.machine(rig._dir.path());
            rig.scheduler.tick(&mut machine, &rig.control, T0 + 10 * MIN).unwrap();
            let tick = rig.scheduler.tick(&mut machine, &rig.control, T0 + HOUR + 10_000).unwrap();
            assert_eq!(tick.started.len(), max_parallel, "health {health:?}, max_parallel = {max_parallel}");
        }
    }
}

/// Tracker #2471: a heartbeat never waits, so each one was skipped.
#[test]
fn a_heartbeat_runs_when_the_pool_may_not_be_asked_and_max_parallel_is_still_the_limit() {
    let mut rig = rig_with(AutomationKind::Heartbeat, HOURLY, "UTC", None);
    rig.machine.may_not_ask = true;
    rig.tick(T0 + 10 * MIN);
    let tick = rig.tick(T0 + HOUR + 10_000);
    assert_eq!((tick.started.len(), tick.skipped.len()), (1, 0), "{tick:?}");

    let mut busy = self::rig(HOURLY);
    busy.machine.may_not_ask = true;
    busy.machine.running = 1;
    busy.tick(T0 + 10 * MIN);
    assert!(busy.tick(T0 + HOUR + 10_000).started.is_empty(), "max_parallel is one");
    assert_eq!(busy.tick(T0 + HOUR + 40 * MIN).skipped[0].1, "node busy");
}

#[cfg(unix)]
#[test]
fn a_ragon_serve_that_does_not_answer_just_now_holds_the_runs_and_the_inbox_says_why() {
    // It answers its health check, but not how many sessions it has.
    for (health, silent) in [
        ("ok", None),
        ("ok", Some((503, "busy"))),
        ("ok", Some((404, "not found"))),
        ("ok", Some((501, ""))),
        ("ok", Some((200, "llamacpp:requests_processing 0\nragon:batch 4\n"))),
        ("ok", Some((200, ""))),
        ("ok", Some((200, "sglang:num_running_reqs 0\nragon:batch 4\n"))),
        ("", None),
        ("", Some((503, "busy"))),
    ] {
        let server = ModelStandIn::new(Some((200, health)), silent);
        let mut rig = three_due(2);
        let mut machine = server.machine(rig._dir.path());
        rig.scheduler.tick(&mut machine, &rig.control, T0 + 10 * MIN).unwrap();
        let due = T0 + HOUR + 10_000;
        for at in [due, due + 6 * MIN, due + 7 * MIN] {
            let tick = rig.scheduler.tick(&mut machine, &rig.control, at).unwrap();
            assert!(tick.started.is_empty() && tick.skipped.is_empty(), "{health:?} {silent:?}: {tick:?}");
        }
        let reasons = inbox_reasons(&rig);
        assert_eq!(reasons.len(), 3, "one note per waiting run, {health:?} {silent:?}: {reasons:?}");
        assert!(reasons.iter().all(|reason| reason.contains("did not say how many sessions")), "{reasons:?}");

        server.answers.lock().unwrap().1 = Some((200, "ragon:sessions 5\n"));
        let tick = rig.scheduler.tick(&mut machine, &rig.control, due + 8 * MIN).unwrap();
        assert_eq!(tick.started.len(), 3, "{health:?} {silent:?}: they start once it answers");
    }
}

#[test]
fn a_pool_with_no_session_beyond_the_two_for_people_says_so_in_the_inbox() {
    let mut rig = rig(HOURLY);
    rig.machine.pool = Some(2);
    rig.tick(T0 + 10 * MIN);
    rig.tick(T0 + HOUR + 10_000);
    assert!(inbox_reasons(&rig).is_empty(), "a short wait is no news");
    rig.tick(T0 + HOUR + 6 * MIN);
    rig.tick(T0 + HOUR + 7 * MIN);
    let reasons = inbox_reasons(&rig);
    assert_eq!(reasons.len(), 1, "{reasons:?}");
    assert!(reasons[0].contains("kept for people"), "{reasons:?}");
    let skipped = rig.tick(T0 + HOUR + 40 * MIN).skipped;
    assert_eq!(skipped.len(), 1);
    assert!(skipped[0].1.contains("kept for people"), "{skipped:?}");
    assert!(rig.machine.started.is_empty());
}

#[test]
fn a_run_that_waits_behind_another_run_leaves_no_note() {
    let mut rig = rig(HOURLY);
    rig.machine.running = 1;
    rig.tick(T0 + 10 * MIN);
    rig.tick(T0 + HOUR + 10_000);
    rig.tick(T0 + HOUR + 6 * MIN);
    assert!(inbox_reasons(&rig).is_empty());
    assert_eq!(rig.tick(T0 + HOUR + 40 * MIN).skipped[0].1, "node busy");
}

#[test]
fn expired_model_and_slot_waits_do_not_start_when_wake_frees_resources() {
    // What the run waits for, and the reason its skip gives.
    for (wait, reason) in [("model", "model down"), ("slot", "node busy"), ("place", "node busy")] {
        let mut rig = rig(HOURLY);
        rig.tick(T0 + 10 * MIN);
        match wait {
            "model" => rig.machine.model_up = false,
            "slot" => rig.machine.running = 1,
            _ => rig.machine.room = Ok(false),
        }
        let due = T0 + HOUR;
        rig.tick(due + 10_000);
        assert!(rig.machine.started.is_empty());
        // No tick for 45 minutes (the machine slept); on wake the resource is there.
        rig.machine.model_up = true;
        rig.machine.running = 0;
        rig.machine.room = Ok(true);
        rig.tick(due + 45 * MIN);
        assert!(rig.machine.started.is_empty(), "{wait}: started {:?}", rig.machine.started);
        let skipped: Vec<_> = rig.records().into_iter().filter(|record| record.state == RunState::Skipped).collect();
        assert_eq!(skipped.len(), 1, "{wait}");
        assert_eq!(skipped[0].skip_reason.as_deref(), Some(reason), "{wait}");
    }
}

#[test]
fn a_project_held_behind_the_one_before_it_is_not_overdue_after_a_sleep() {
    let projects = [TempDir::new().unwrap(), TempDir::new().unwrap()];
    let mut rig = rig(HOURLY);
    let patch = AutomationPatch {
        cwds: Some(projects.iter().map(|dir| dir.path().display().to_string()).collect()),
        ..AutomationPatch::default()
    };
    rig.store.update("watch", &patch, None, T0).unwrap();
    rig.tick(T0 + 10 * MIN);
    rig.tick(T0 + HOUR + 10_000);
    assert_eq!(rig.machine.started.len(), 1, "one project at a time");
    // The first project ends and the machine sleeps before the next tick.
    rig.machine.running = 0;
    rig.tick(T0 + HOUR + 45 * MIN);
    assert_eq!(rig.machine.started.len(), 2, "{:?}", rig.records());
}

#[test]
fn accepted_run_now_survives_restart_before_first_tick() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + MIN);
    let api = |control: std::sync::Arc<Control>, store: AutomationStore| {
        ragon_automations_sched::Api::new(store, "box-a", control, std::sync::Arc::new(|| {}), std::sync::Arc::new(|| false))
    };
    let answer = api(std::sync::Arc::new(Control::default()), rig.store.clone())
        .handle("POST", "/api/automations/watch/run", &Default::default(), b"", T0 + 2 * MIN)
        .unwrap();
    assert_eq!(answer.status, 202);
    let run_id = answer.body["run_id"].as_str().unwrap().to_string();

    // The process ends before a tick took the request: everything in memory is gone.
    rig.scheduler = Scheduler::new(rig.store.clone(), Settings::new("box-a", "UTC"));
    rig.control = Control::default();
    rig.tick(T0 + 3 * MIN);
    assert_eq!(rig.machine.started, vec![run_id.clone()]);
    assert_eq!(rig.store.find_run(&run_id).unwrap().automation_id, "watch");

    // Taken once: another restart does not run it again.
    rig.machine.running = 0;
    rig.scheduler = Scheduler::new(rig.store.clone(), Settings::new("box-a", "UTC"));
    rig.tick(T0 + 4 * MIN);
    assert_eq!(rig.machine.started.len(), 1);
}

/// Answers a Run now through the API the way another process on the same store does, with its own
/// `Control`, and returns the run id of the 202.
fn run_now_from_the_api(rig: &Rig, now_ms: i64) -> String {
    let api = ragon_automations_sched::Api::new(rig.store.clone(), "box-a", std::sync::Arc::new(Control::default()), std::sync::Arc::new(|| {}), std::sync::Arc::new(|| false));
    let answer = api.handle("POST", "/api/automations/watch/run", &Default::default(), b"", now_ms).unwrap();
    assert_eq!(answer.status, 202);
    answer.body["run_id"].as_str().unwrap().to_string()
}

#[cfg(unix)]
#[test]
fn accepted_run_now_survives_a_first_tick_that_could_not_read_the_store() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut rig = rig(HOURLY);
    rig.tick(T0 + MIN);
    let run_id = run_now_from_the_api(&rig, T0 + 2 * MIN);
    rig.scheduler = Scheduler::new(rig.store.clone(), Settings::new("box-a", "UTC"));
    let automations = rig.store.automation_dir("watch").parent().unwrap().to_path_buf();
    std::fs::set_permissions(&automations, std::fs::Permissions::from_mode(0o000)).unwrap();
    let failed = rig.scheduler.tick(&mut rig.machine, &rig.control, T0 + 3 * MIN);
    std::fs::set_permissions(&automations, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(failed.is_err(), "the store was readable: run this test as a user that file modes apply to");
    rig.tick(T0 + 4 * MIN);
    assert_eq!(rig.machine.started, vec![run_id]);
}

#[test]
fn a_run_now_accepted_by_another_process_runs_on_the_loop_that_has_booted() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + MIN);
    let run_id = run_now_from_the_api(&rig, T0 + 2 * MIN);
    rig.tick(T0 + 3 * MIN);
    assert_eq!(rig.machine.started, vec![run_id]);
}

#[test]
fn a_dropped_run_now_is_kept_until_its_record_can_be_written() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + MIN);
    let run_id = run_now_from_the_api(&rig, T0 + 2 * MIN);
    // It moves to another machine before a tick takes it, and its record cannot be written: a
    // folder is where the file goes.
    rig.store.save_sidecar("watch", &Sidecar { node: Some("box-b".to_string()), ..Sidecar::default() }).unwrap();
    let record = rig.store.run_record_path("watch", &run_id);
    std::fs::create_dir_all(&record).unwrap();
    rig.tick(T0 + 3 * MIN);
    assert!(rig.machine.started.is_empty());
    std::fs::remove_dir(&record).unwrap();
    rig.tick(T0 + 4 * MIN);
    assert_eq!(rig.store.find_run(&run_id).unwrap().state, RunState::Skipped);
}

#[test]
fn a_run_now_that_waits_for_a_slot_is_queued_once() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + MIN);
    let run_id = run_now_from_the_api(&rig, T0 + 2 * MIN);
    rig.machine.running = 3;
    rig.machine.active_automation = Some("other");
    rig.tick(T0 + 3 * MIN);
    rig.tick(T0 + 4 * MIN);
    assert!(rig.machine.started.is_empty());
    assert!(rig.records().is_empty());
    rig.machine.running = 0;
    rig.tick(T0 + 5 * MIN);
    rig.tick(T0 + 6 * MIN);
    assert_eq!(rig.machine.started, vec![run_id]);
    assert_eq!(rig.records().len(), 1);
}

#[test]
fn a_saved_run_now_with_a_terminal_record_is_not_replayed_after_restart() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + MIN);
    let run_id = run_now_from_the_api(&rig, T0 + 2 * MIN);
    rig.machine.running = 3;
    rig.machine.active_automation = Some("other");
    rig.tick(T0 + 3 * MIN);
    assert!(rig.records().is_empty());
    let queue_path = rig.store.sidecars_root().join("queue.json");
    let saved_queue = std::fs::read(&queue_path).unwrap();

    rig.machine.running = 0;
    rig.tick(T0 + 4 * MIN);
    assert_eq!(rig.machine.started, vec![run_id.clone()]);
    let mut record = rig.store.load_run("watch", &run_id).unwrap();
    record.state = RunState::Done;
    record.ended_at_ms = Some(T0 + 5 * MIN);
    rig.store.save_run(&record).unwrap();
    let record_path = rig.store.run_record_path("watch", &run_id);
    let terminal_record = std::fs::read(&record_path).unwrap();

    // Restore the on-disk queue from before the launch, as if its update was lost.
    std::fs::write(&queue_path, saved_queue).unwrap();
    rig.scheduler = Scheduler::new(rig.store.clone(), Settings::new("box-a", "UTC"));
    rig.machine.running = 0;
    rig.tick(T0 + 6 * MIN);
    assert_eq!(rig.machine.started, vec![run_id], "restart launched the completed run again");
    assert_eq!(std::fs::read(&record_path).unwrap(), terminal_record);
}

#[test]
fn a_run_now_of_a_deleted_automation_is_given_up() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + MIN);
    run_now_from_the_api(&rig, T0 + 2 * MIN);
    rig.store.remove_to_trash("watch", T0 + 2 * MIN).unwrap();
    rig.tick(T0 + 3 * MIN);
    assert_eq!(rig.tick(T0 + 4 * MIN).errors, Vec::<String>::new());
    assert!(rig.machine.started.is_empty());
    assert_eq!(std::fs::read_dir(rig.store.sidecars_root().join(".requests")).unwrap().count(), 0);
}

/// A file where the run records go: every `save_run` fails until [`unblock`] takes it away.
fn block(rig: &Rig) {
    block_dir(&rig.store.runs_dir("watch"));
}

fn block_dir(runs: &std::path::Path) {
    let _ = std::fs::remove_dir_all(runs);
    std::fs::create_dir_all(runs.parent().unwrap()).unwrap();
    std::fs::write(runs, "in the way").unwrap();
}

fn unblock(rig: &Rig) {
    std::fs::remove_file(rig.store.runs_dir("watch")).unwrap();
}

// Bug #2682: a store that fails for a moment loses neither a due run nor a queued one.
#[test]
fn a_due_run_whose_record_cannot_be_written_starts_on_the_next_tick() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    block(&rig);
    let _ = rig.scheduler.tick(&mut rig.machine, &rig.control, T0 + HOUR + 30_000);
    assert!(rig.machine.started.is_empty());
    unblock(&rig);
    rig.tick(T0 + HOUR + 40_000);
    assert_eq!(rig.machine.started.len(), 1);
    assert_eq!(rig.records()[0].scheduled_at_ms, T0 + HOUR);
}

#[test]
fn a_missed_record_that_cannot_be_written_is_written_on_the_next_tick_and_the_catch_up_runs() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    block(&rig);
    let _ = rig.scheduler.tick(&mut rig.machine, &rig.control, T0 + 5 * HOUR + 30 * MIN);
    unblock(&rig);
    rig.tick(T0 + 5 * HOUR + 30 * MIN + 10_000);
    assert_eq!(rig.machine.started.len(), 1);
    assert_eq!(rig.count(RunState::Missed), 4);
}

// Bug #2682: the tick time does not move past a record that was not written, so a restart writes it.
#[test]
fn a_restart_after_an_unwritable_record_still_writes_it() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    block(&rig);
    let failed = rig.scheduler.tick(&mut rig.machine, &rig.control, T0 + 5 * HOUR + 30 * MIN);
    assert!(failed.is_err());
    unblock(&rig);
    rig.scheduler = Scheduler::new(rig.store.clone(), Settings::new("box-a", "UTC"));
    rig.tick(T0 + 5 * HOUR + 30 * MIN + 10_000);
    assert_eq!(rig.count(RunState::Missed), 4);
}

/// Ticks while no record of `watch` can be written, then twice more once it can.
fn tick_blocked_then_free(rig: &mut Rig) {
    block(rig);
    let _ = rig.scheduler.tick(&mut rig.machine, &rig.control, T0 + 10 * MIN);
    assert!(rig.store.find_run("run-gone").is_err(), "the store is blocked");
    unblock(rig);
    rig.machine.running = 0;
    rig.tick(T0 + 11 * MIN);
    rig.machine.running = 0;
    rig.tick(T0 + 12 * MIN);
}

// Bug #2682: a request the API accepted keeps its id until its end is written, and so does the one behind it.
#[test]
fn a_run_now_that_cannot_run_any_more_is_kept_until_its_end_is_written() {
    for (case, reason) in [("deleted", "this automation is gone"), ("moved", "this automation runs on another machine"), ("invalid", "invalid file:")] {
        let mut rig = rig(HOURLY);
        create(&rig.store, "other", AutomationKind::Cron, HOURLY, T0, None);
        rig.tick(T0 + MIN);
        assert!(rig.control.request_run("watch", "run-gone") && rig.control.request_run("other", "run-behind"));
        let path = rig.store.automation_toml_path("watch");
        let whole = std::fs::read_to_string(&path).unwrap();
        match case {
            "deleted" => drop(rig.store.remove_to_trash("watch", T0 + MIN).unwrap()),
            "moved" => {
                let sidecar = Sidecar { node: Some("box-b".to_string()), ..Sidecar::default() };
                rig.store.update("watch", &AutomationPatch::default(), Some(&sidecar), T0 + MIN).unwrap();
            }
            _ => {
                std::fs::write(&path, whole.replace("FREQ=HOURLY", "FREQ=NEVER")).unwrap();
                assert!(!rig.store.load("watch").unwrap().is_valid());
            }
        }
        block(&rig);
        let _ = rig.scheduler.tick(&mut rig.machine, &rig.control, T0 + 10 * MIN);
        unblock(&rig);
        if case == "invalid" {
            // Repaired in the meantime: the request ended when it could not run, and does not start now.
            std::fs::write(&path, whole).unwrap();
        }
        rig.machine.running = 0;
        rig.tick(T0 + 11 * MIN);
        rig.tick(T0 + 12 * MIN);
        let gone = rig.store.find_run("run-gone").unwrap_or_else(|err| panic!("{case}: {err}"));
        assert_eq!(gone.state, RunState::Skipped, "{case}");
        assert!(gone.skip_reason.as_deref().unwrap().starts_with(reason), "{case}: {gone:?}");
        assert!(rig.store.find_run("run-behind").is_ok(), "{case}: the request behind it");
        assert_eq!(rig.machine.started, ["run-behind"], "{case}");
        assert_eq!(rig.machine.left.iter().filter(|id| *id == "run-gone").count(), 0, "{case}: it never stood in line");
    }
}

#[test]
fn a_second_run_now_whose_skip_cannot_be_written_loses_neither_itself_nor_the_one_behind_it() {
    let mut rig = rig(HOURLY);
    create(&rig.store, "other", AutomationKind::Cron, HOURLY, T0, None);
    rig.machine.running = 1;
    rig.control.request_run("watch", "run-first");
    rig.tick(T0 + MIN);
    assert!(rig.control.request_run("watch", "run-gone") && rig.control.request_run("other", "run-behind"));
    tick_blocked_then_free(&mut rig);
    assert_eq!(rig.store.find_run("run-gone").unwrap().skip_reason.as_deref(), Some("a run of this automation is already queued"));
    let mut started = rig.machine.started.clone();
    started.sort();
    assert_eq!(started, ["run-behind", "run-first"]);
}

#[test]
fn a_second_run_now_of_a_deleted_automation_gets_its_record_too() {
    let mut rig = rig(HOURLY);
    rig.machine.running = 1;
    rig.control.request_run("watch", "run-first");
    rig.tick(T0 + MIN);
    rig.control.request_run("watch", "run-second");
    // Its file was deleted by hand; the folder of its records is still there.
    std::fs::create_dir_all(rig.store.runs_dir("watch")).unwrap();
    std::fs::remove_dir_all(rig.store.automation_toml_path("watch").parent().unwrap()).unwrap();
    rig.tick(T0 + 2 * MIN);
    for id in ["run-first", "run-second"] {
        assert_eq!(rig.store.find_run(id).unwrap().state, RunState::Skipped, "{id}");
    }
}

// An automation in the trash took its records along: a request for it has no place for a record and ends at once.
#[test]
fn a_run_now_of_an_automation_in_the_trash_does_not_stay_in_the_queue() {
    let mut rig = rig(HOURLY);
    create(&rig.store, "other", AutomationKind::Cron, HOURLY, T0, None);
    rig.machine.running = 1;
    rig.control.request_run("watch", "run-first");
    rig.control.request_run("other", "run-behind");
    rig.tick(T0 + MIN);
    rig.control.request_run("watch", "run-second");
    rig.store.remove_to_trash("watch", T0 + MIN).unwrap();
    rig.machine.running = 0;
    assert_eq!(rig.tick(T0 + 2 * MIN).errors.len(), 2, "each request is named once");
    assert_eq!(rig.machine.started, ["run-behind"]);
    let after = rig.tick(T0 + 3 * MIN);
    assert!(after.errors.is_empty(), "{:?}", after.errors);
    assert!(!rig.store.runs_dir("watch").exists(), "the folder in the trash is not made again");
}

#[test]
fn an_end_that_waits_to_be_written_survives_a_restart_and_the_administrators_switch() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + MIN);
    rig.control.request_run("watch", "run-gone");
    rig.store.remove_to_trash("watch", T0 + MIN).unwrap();
    block(&rig);
    let _ = rig.scheduler.tick(&mut rig.machine, &rig.control, T0 + 2 * MIN);
    rig.scheduler = Scheduler::new(rig.store.clone(), Settings::new("box-a", "UTC"));
    rig.machine.disabled = true;
    let _ = rig.scheduler.tick(&mut rig.machine, &rig.control, T0 + 3 * MIN);
    unblock(&rig);
    rig.machine.disabled = false;
    rig.tick(T0 + 4 * MIN);
    assert_eq!(rig.store.find_run("run-gone").unwrap().skip_reason.as_deref(), Some("this automation is gone"));
}

#[test]
fn a_failed_start_whose_end_cannot_be_written_is_not_left_starting() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + MIN);
    rig.machine.fails_and_blocks = Some(rig.store.runs_dir("watch"));
    rig.control.request_run("watch", "run-gone");
    let _ = rig.scheduler.tick(&mut rig.machine, &rig.control, T0 + 2 * MIN);
    unblock(&rig);
    rig.tick(T0 + 3 * MIN);
    let record = rig.store.find_run("run-gone").unwrap();
    assert_eq!((record.state, record.error.as_deref()), (RunState::Failed, Some("the runner is not installed")));
    assert_eq!(rig.machine.started, ["run-gone"], "it is not started again");
}

/// Takes the file away and puts a folder in its place: on every system it can neither be read nor replaced.
fn put_aside(path: &std::path::Path) -> std::path::PathBuf {
    let aside = path.with_extension("aside");
    if path.exists() {
        std::fs::rename(path, &aside).unwrap();
    }
    std::fs::create_dir_all(path).unwrap();
    aside
}

fn put_back(path: &std::path::Path, aside: &std::path::Path) {
    std::fs::remove_dir(path).unwrap();
    if aside.exists() {
        std::fs::rename(aside, path).unwrap();
    }
}

#[test]
fn a_stored_queue_that_cannot_be_read_or_decoded_is_kept_and_its_requests_run_once() {
    for case in ["not readable", "cut off", "not text", "empty"] {
        let mut rig = rig(HOURLY);
        create(&rig.store, "other", AutomationKind::Cron, HOURLY, T0, None);
        rig.machine.running = 1;
        rig.control.request_run("watch", "run-first");
        rig.tick(T0 + MIN);
        let queue = rig.queue_file();
        let whole = std::fs::read(&queue).unwrap();
        let damaged: Option<Vec<u8>> = match case {
            "cut off" => Some(whole[..whole.len() / 2].to_vec()),
            "not text" => Some(b"[\"\xff\xfe\"]".to_vec()),
            "empty" => Some(Vec::new()),
            _ => None,
        };
        let aside = match &damaged {
            Some(bytes) => {
                std::fs::write(&queue, bytes).unwrap();
                None
            }
            None => Some(put_aside(&queue)),
        };
        rig.restart();
        // Accepted while the queue cannot be read.
        rig.control.request_run("other", "run-later");
        for minute in [2, 3] {
            let said = rig.try_tick(T0 + minute * MIN).err().map(|err| err.to_string()).unwrap_or_default();
            assert!(said.contains("queue.json"), "{case}: the tick names the file: {said:?}");
        }
        match (&damaged, &aside) {
            (Some(bytes), _) => assert_eq!(&std::fs::read(&queue).unwrap(), bytes, "{case}: the file is as it was"),
            (None, Some(aside)) => put_back(&queue, aside),
            (None, None) => unreachable!(),
        }
        std::fs::write(&queue, &whole).unwrap();
        for minute in 4..8 {
            rig.machine.running = 0;
            rig.tick(T0 + minute * MIN);
        }
        let mut started = rig.machine.started.clone();
        started.sort();
        assert_eq!(started, ["run-first", "run-later"], "{case}");
        assert_eq!(rig.store.list_runs(None, None).unwrap().len(), 2, "{case}: one record for each id");
    }
}

#[test]
fn an_entry_of_an_older_queue_file_whose_run_has_a_record_does_not_run_again() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.running = 1;
    rig.control.request_run("watch", "run-first");
    rig.tick(T0 + HOUR + 10_000);
    let older = std::fs::read(rig.queue_file()).unwrap();
    rig.machine.running = 0;
    rig.tick(T0 + HOUR + 20_000);
    rig.machine.running = 0;
    rig.tick(T0 + HOUR + 30_000);
    assert_eq!(rig.machine.started.len(), 2, "the request and the due run");
    for mut record in rig.records() {
        record.state = RunState::Done;
        record.ended_at_ms = Some(T0 + HOUR + 40_000);
        rig.store.save_run(&record).unwrap();
    }
    // The writes of the queue since then had failed, and the process ended.
    std::fs::write(rig.queue_file(), older).unwrap();
    rig.restart();
    for second in [50_000, 55_000, 59_000] {
        rig.machine.running = 0;
        rig.tick(T0 + HOUR + second);
    }
    assert_eq!(rig.machine.started.len(), 2, "{:?}", rig.machine.started);
    assert_eq!((rig.records().len(), rig.count(RunState::Done)), (2, 2), "{:?}", rig.records());
}

#[test]
fn a_due_run_in_a_queue_that_could_not_be_written_is_not_lost_by_a_restart() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    let queue = rig.queue_file();
    let aside = put_aside(&queue);
    rig.machine.running = 1;
    let _ = rig.try_tick(T0 + HOUR + 10_000);
    put_back(&queue, &aside);
    rig.restart();
    rig.machine.running = 0;
    rig.tick(T0 + HOUR + 30_000);
    assert_eq!(rig.machine.started.len(), 1);
    assert_eq!(rig.records()[0].scheduled_at_ms, T0 + HOUR);
}

// The queue file as 0.9.12 wrote it before the fields of these repairs.
#[test]
fn an_older_queue_file_is_understood() {
    let mut rig = rig(HOURLY);
    std::fs::create_dir_all(rig.store.sidecars_root()).unwrap();
    let ended = serde_json::to_value(RunRecord::skipped("run-ended".to_string(), "watch", T0, T0, Some("box-a".to_string()), "node busy")).unwrap();
    let entry = |id: Option<&str>, manual: bool| serde_json::json!({ "automation_id": "watch", "scheduled_ms": T0, "first_ms": T0, "next_check_ms": T0, "wait": "Slot", "run_id": id, "manual": manual });
    let mut waiting = entry(Some("run-ended"), true);
    waiting["ending"] = ended;
    let file = serde_json::json!([entry(Some("run-asked"), true), entry(None, false), waiting]);
    std::fs::write(rig.queue_file(), file.to_string()).unwrap();
    for minute in 1..4 {
        rig.machine.running = 0;
        rig.tick(T0 + minute * MIN);
    }
    assert_eq!((rig.machine.started.len(), rig.machine.started[0].as_str()), (2, "run-asked"));
    assert_eq!(rig.store.find_run("run-ended").unwrap().state, RunState::Skipped);
}

// A damaged record was a skip or a run, nobody can say which: the notice comes at the third skip of either reading.
#[test]
fn a_damaged_record_in_the_history_does_not_take_the_notice_of_a_third_skip_away() {
    for (before, notices) in [
        // It was the second of three skips, or it ended the skips.
        (&["skip", "damaged"][..], [true, false, true, false]),
        (&["skip", "skip", "skip", "damaged"][..], [false, false, true, false]),
        (&["damaged", "damaged"][..], [true, true, true, false]),
        (&["skip", "run", "damaged"][..], [false, true, true, false]),
    ] {
        let mut rig = rig(HOURLY);
        let mut damaged = Vec::new();
        for (n, kind) in (1_i64..).zip(before) {
            let at = T0 + n * 1_000;
            let run_id = format!("run-{at}-00000a");
            let mut record = RunRecord::skipped(run_id.clone(), "watch", at, at, Some("box-a".to_string()), "node busy");
            if *kind == "run" {
                record.state = RunState::Done;
                record.skip_reason = None;
            }
            rig.store.save_run(&record).unwrap();
            if *kind == "damaged" {
                let path = rig.store.run_record_path("watch", &run_id);
                std::fs::write(&path, b"{ cut o").unwrap();
                damaged.push(path);
            }
        }
        rig.machine.running = 1;
        rig.control.request_run("watch", "run-waits");
        rig.tick(T0 + MIN);
        let mut seen = Vec::new();
        for n in 2..6_i64 {
            let run_id = format!("run-{}-00000b", T0 + n * MIN);
            rig.control.request_run("watch", &run_id);
            rig.tick(T0 + n * MIN);
            let record = rig.store.find_run(&run_id).unwrap();
            assert_eq!(record.state, RunState::Skipped, "{before:?}");
            assert_eq!(!record.archived, record.error.is_some_and(|text| text.starts_with("skipped 3 times in a row")), "{before:?}");
            seen.push(!record.archived);
        }
        assert_eq!(seen, notices, "{before:?}");
        assert!(damaged.iter().all(|path| std::fs::read(path).unwrap() == b"{ cut o"), "{before:?}");
    }
}

#[test]
fn an_interrupted_run_whose_record_cannot_be_read_at_the_start_is_closed_later() {
    let mut rig = rig(HOURLY);
    rig.control.request_run("watch", "run-cut");
    rig.tick(T0 + MIN);
    let path = rig.store.run_record_path("watch", "run-cut");
    let aside = put_aside(&path);
    rig.restart();
    rig.tick(T0 + 2 * MIN);
    put_back(&path, &aside);
    rig.tick(T0 + 3 * MIN);
    let cut = rig.store.find_run("run-cut").unwrap();
    assert_eq!((cut.state, cut.error.as_deref()), (RunState::Failed, Some("interrupted")));
    assert_eq!(rig.machine.started, ["run-cut"]);
}

/// Cuts the record off, as a torn write leaves it.
fn damage(rig: &Rig, run_id: &str) {
    std::fs::write(rig.store.run_record_path("watch", run_id), b"{ cut o").unwrap();
}

/// A new process on the store, with room for a run on each of its ticks.
fn restart_with_room(rig: &mut Rig, from_ms: i64) {
    rig.restart();
    for second in 1..5 {
        rig.machine.running = 0;
        rig.tick(from_ms + second * 10_000);
    }
}

// Bug #2682: the queue on disk is older than a run that was started from it, and the run's record is damaged.
#[test]
fn a_stale_queue_entry_whose_record_is_damaged_does_not_run_again() {
    for manual in [true, false] {
        let mut rig = rig(HOURLY);
        rig.tick(T0 + 10 * MIN);
        rig.machine.running = 1;
        let start = T0 + if manual { 20 * MIN } else { HOUR };
        if manual {
            rig.control.request_run("watch", "run-asked");
        }
        rig.tick(start + 10_000);
        let stale = std::fs::read(rig.queue_file()).unwrap();
        rig.machine.running = 0;
        rig.tick(start + 20_000);
        assert_eq!(rig.machine.started.len(), 1, "manual {manual}");
        let run_id = rig.machine.started[0].clone();
        damage(&rig, &run_id);
        std::fs::write(rig.queue_file(), stale).unwrap();
        restart_with_room(&mut rig, start + 30_000);
        assert_eq!(rig.machine.started, [run_id.as_str()], "manual {manual}");
        assert_eq!(std::fs::read(rig.store.run_record_path("watch", &run_id)).unwrap(), b"{ cut o", "manual {manual}: left as it is");
    }
}

// Bug #2682: the same with a record that is whole but cannot be read for a while; then the run is closed as interrupted.
#[cfg(unix)]
#[test]
fn a_stale_queue_entry_whose_record_cannot_be_read_does_not_run_again() {
    use std::os::unix::fs::PermissionsExt;
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.running = 1;
    rig.tick(T0 + HOUR + 10_000);
    let stale = std::fs::read(rig.queue_file()).unwrap();
    rig.machine.running = 0;
    rig.tick(T0 + HOUR + 20_000);
    assert_eq!(rig.machine.started.len(), 1);
    let run_id = rig.machine.started[0].clone();
    let record = rig.store.run_record_path("watch", &run_id);
    let mode = |bits| std::fs::set_permissions(&record, std::fs::Permissions::from_mode(bits)).unwrap();
    mode(0o000);
    std::fs::write(rig.queue_file(), stale).unwrap();
    restart_with_room(&mut rig, T0 + HOUR + 30_000);
    assert_eq!(rig.machine.started, [run_id.as_str()]);
    mode(0o600);
    rig.tick(T0 + HOUR + 80_000);
    let closed = rig.store.find_run(&run_id).unwrap();
    assert_eq!((closed.state, closed.error.as_deref()), (RunState::Failed, Some("interrupted")));
}

// Bug #2682: as above for an entry of a release that gave a due run its id only when it started.
#[test]
fn a_stale_queue_entry_without_an_id_does_not_run_beside_a_damaged_record() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.running = 1;
    rig.tick(T0 + HOUR + 10_000);
    let mut stale: serde_json::Value = serde_json::from_slice(&std::fs::read(rig.queue_file()).unwrap()).unwrap();
    stale[0]["run_id"] = serde_json::Value::Null;
    std::fs::write(rig.queue_file(), stale.to_string()).unwrap();
    let runs = rig.store.runs_dir("watch");
    std::fs::create_dir_all(&runs).unwrap();
    std::fs::write(runs.join(format!("run-{}-00000a.json", T0 + HOUR + 20_000)), b"{ cut o").unwrap();
    restart_with_room(&mut rig, T0 + HOUR + 30_000);
    assert!(rig.machine.started.is_empty(), "{:?}", rig.machine.started);
    assert_eq!((rig.records().len(), rig.count(RunState::Missed)), (1, 1), "the time is named: {:?}", rig.records());
    rig.tick(T0 + 2 * HOUR + 10_000);
    assert_eq!(rig.machine.started.len(), 1, "the next time runs");
}

// Bug #2682: the process ended before the tick that started the run was saved, so the time is due once more.
#[test]
fn a_due_time_whose_run_left_a_damaged_record_does_not_run_again() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    let queue = rig.queue_file();
    let aside = put_aside(&queue);
    let _ = rig.try_tick(T0 + HOUR + 10_000);
    put_back(&queue, &aside);
    assert_eq!(rig.machine.started.len(), 1);
    let run_id = rig.machine.started[0].clone();
    damage(&rig, &run_id);
    restart_with_room(&mut rig, T0 + HOUR + 30_000);
    assert_eq!(rig.machine.started, [run_id.as_str()]);
    assert_eq!(rig.count(RunState::Missed), 1, "the time is named: {:?}", rig.records());
    rig.machine.running = 0;
    rig.tick(T0 + 2 * HOUR + 10_000);
    assert_eq!(rig.machine.started.len(), 2, "the next time runs");
}

// Bug #2682: a request the API saved, with its record damaged and no entry in the queue.
#[test]
fn a_saved_request_whose_record_is_damaged_does_not_run_again() {
    let mut rig = rig(HOURLY);
    rig.control.request_run("watch", "run-asked");
    rig.tick(T0 + MIN);
    assert_eq!(rig.machine.started, ["run-asked"]);
    damage(&rig, "run-asked");
    let request = rig.store.sidecars_root().join(".requests/run-asked.json");
    std::fs::create_dir_all(request.parent().unwrap()).unwrap();
    std::fs::write(&request, r#"{"automation_id":"watch","run_id":"run-asked"}"#).unwrap();
    restart_with_room(&mut rig, T0 + 2 * MIN);
    assert_eq!(rig.machine.started, ["run-asked"]);
    assert!(!request.exists(), "the request is used up");
}

// #2682: restoring a terminal entry must never manufacture runnable project entries.
#[test]
fn a_terminal_legacy_queue_entry_does_not_fan_out() {
    check_terminal_entry_does_not_fan_out(true);
}

#[test]
fn a_terminal_write_retry_does_not_fan_out() {
    check_terminal_entry_does_not_fan_out(false);
}

fn check_terminal_entry_does_not_fan_out(legacy: bool) {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.running = 1;
    let due = T0 + HOUR;
    rig.tick(due + 10_000);
    let mut stale: serde_json::Value = serde_json::from_slice(&std::fs::read(rig.queue_file()).unwrap()).unwrap();
    let runs = rig.store.runs_dir("watch");
    std::fs::create_dir_all(&runs).unwrap();
    if legacy {
        stale[0]["run_id"] = serde_json::Value::Null;
        std::fs::write(runs.join(format!("run-{}-00000a.json", due + 20_000)), b"{ cut o").unwrap();
    } else {
        let id = "run-terminal";
        let record = RunRecord::missed(id.to_owned(), "watch", due, due + 20_000, Some("box-a".to_owned()));
        stale[0]["run_id"] = serde_json::json!(id);
        stale[0]["ending"] = serde_json::to_value(record).unwrap();
    }
    std::fs::write(rig.queue_file(), stale.to_string()).unwrap();
    let projects = [TempDir::new().unwrap(), TempDir::new().unwrap()];
    let patch = AutomationPatch {
        cwds: Some(projects.iter().map(|dir| dir.path().display().to_string()).collect()),
        ..Default::default()
    };
    rig.store.update("watch", &patch, None, T0).unwrap();
    restart_with_room(&mut rig, due + 30_000);
    assert!(rig.machine.started.is_empty(), "legacy={legacy}: {:?}", rig.machine.started_projects);
    assert_eq!(rig.count(RunState::Missed), 1, "legacy={legacy}");
}

// #2682: the old scheduler ran while its clock was ahead, without saving the queue update.
#[test]
fn an_unread_run_from_before_clock_rollback_is_not_replayed() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    let due = T0 + HOUR;
    let queue = rig.queue_file();
    let aside = put_aside(&queue);
    assert!(rig.try_tick(due + 15 * MIN).is_err());
    put_back(&queue, &aside);
    assert_eq!(rig.machine.started.len(), 1);
    let id = rig.machine.started[0].clone();
    damage(&rig, &id);
    restart_with_room(&mut rig, due + MIN);
    assert_eq!(rig.machine.started, [id]);
    assert_eq!(rig.count(RunState::Missed), 1);
}

// #2682: a metadata failure leaves a due run queued until its recorded state can be checked.
#[cfg(unix)]
#[test]
fn a_due_queue_entry_with_unknown_record_metadata_waits() {
    let mut rig = rig(HOURLY);
    rig.tick(T0 + 10 * MIN);
    rig.machine.running = 1;
    let due = T0 + HOUR;
    rig.tick(due + 10_000);
    let mut queued: serde_json::Value = serde_json::from_slice(&std::fs::read(rig.queue_file()).unwrap()).unwrap();
    let id = "run-queued";
    queued[0]["run_id"] = serde_json::json!(id);
    queued[0]["wait"] = serde_json::json!("Model");
    queued[0]["next_check_ms"] = serde_json::json!(due + 10_000);
    std::fs::write(rig.queue_file(), queued.to_string()).unwrap();
    let record = rig.store.run_record_path("watch", id);
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&record, &record).unwrap();
    rig.restart();
    rig.machine.running = 0;
    let now = due + 20_000;
    assert!(rig.tick(now).next_wake_ms > now + 1, "an unknown record waits for a retry");
    assert!(rig.machine.started.is_empty());
    assert!(std::fs::read_to_string(rig.queue_file()).unwrap().contains(id));
    std::fs::remove_file(record).unwrap();
    rig.tick(due + 90_000);
    assert_eq!(rig.machine.started, [id]);
}

fn delete_watch(api: &Api) -> u16 {
    api.handle("DELETE", "/api/automations/watch", &Default::default(), b"", T0 + MIN)
        .unwrap()
        .status
}

#[test]
fn delete_during_active_run_has_no_post_delete_effects() {
    let mut rig = rig(HOURLY);
    let api = Api::new(
        rig.store.clone(), "box-a", Arc::new(Control::default()), Arc::new(|| {}), Arc::new(|| false),
    );
    rig.machine.alive = true;
    rig.control.request_run("watch", "active-run");
    rig.tick(T0 + MIN);
    assert_eq!(rig.machine.started, ["active-run"]);
    let mut run = rig.store.find_run("active-run").unwrap();

    for state in [RunState::Starting, RunState::Running, RunState::NeedsApproval] {
        run.state = state;
        rig.store.save_run(&run).unwrap();
        assert_eq!(delete_watch(&api), 409, "delete must refuse during {state:?}");
        assert!(rig.store.automation_toml_path("watch").is_file());
    }

    // The held runner can initialize memory and finish only because deletion was refused.
    let memory = rig.store.ensure_memory_file("watch").unwrap();
    assert!(memory.is_file());
    run.state = RunState::Done;
    rig.store.save_run(&run).unwrap();
    assert_eq!(delete_watch(&api), 200);
    assert!(!memory.exists());
    assert!(!rig.store.sidecar_dir("watch").exists());
}

#[test]
fn deletion_before_admission_prevents_launch() {
    let mut rig = rig(HOURLY);
    let api = Api::new(
        rig.store.clone(), "box-a", Arc::new(Control::default()), Arc::new(|| {}), Arc::new(|| false),
    );
    rig.machine.before_admission = Some(Box::new(move || assert_eq!(delete_watch(&api), 200)));
    create(&rig.store, "sibling", AutomationKind::Cron, HOURLY, T0, None);
    create(&rig.store, "queued", AutomationKind::Cron, HOURLY, T0, None);
    rig.control.request_run("watch", "losing-run");
    rig.control.request_run("sibling", "sibling-run");
    rig.control.request_run("queued", "queued-run");
    rig.machine.pool = Some(3);
    let report = rig.scheduler.tick(&mut rig.machine, &rig.control, T0 + MIN).unwrap();
    assert_eq!(rig.machine.asked, ["losing-run", "sibling-run"]);
    assert_eq!(rig.machine.left, ["losing-run"]);
    assert_eq!(rig.machine.started, ["sibling-run"]);
    assert_eq!(report.started, ["sibling-run"]);
    assert_eq!(rig.store.load_scheduler_state().unwrap().last_tick_ms, Some(T0 + MIN));
    assert!(!rig.store.sidecar_dir("watch").exists());

    rig.machine.running = 0;
    let report = rig.scheduler.tick(&mut rig.machine, &rig.control, T0 + 2 * MIN).unwrap();
    assert_eq!(report.started, ["queued-run"]);
}

#[test]
fn deletion_before_skip_or_wait_note_does_not_abort_tick() {
    for skip in [true, false] {
        let mut rig = rig(HOURLY);
        rig.tick(T0 + MIN);
        rig.machine.project_missing = skip;
        rig.machine.benchmark = (!skip).then(|| "fixture benchmark".to_string());
        let store = rig.store.clone();
        *rig.machine.before_record.get_mut() = Some(Box::new(move || {
            store.remove_to_trash("watch", T0 + HOUR).unwrap();
        }));

        let report = rig.scheduler.tick(&mut rig.machine, &rig.control, T0 + HOUR).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.skipped.is_empty());
        assert_eq!(rig.store.load_scheduler_state().unwrap().last_tick_ms, Some(T0 + HOUR));
        assert!(!rig.store.sidecar_dir("watch").exists());
    }
}

#[test]
fn deletion_before_missed_history_does_not_abort_tick() {
    for hours in [2, 103] {
        let mut rig = rig(HOURLY);
        create(&rig.store, "sibling", AutomationKind::Cron, HOURLY, T0, None);
        rig.machine.model_up = false;
        rig.control.request_run("sibling", "first");
        rig.tick(T0 + MIN);
        rig.control.request_run("sibling", "duplicate");
        let store = rig.store.clone();
        let now = T0 + hours * HOUR;
        *rig.machine.before_record.get_mut() = Some(Box::new(move || {
            store.remove_to_trash("watch", now).unwrap();
        }));

        let report = rig.scheduler.tick(&mut rig.machine, &rig.control, now).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(rig.store.load_scheduler_state().unwrap().last_tick_ms, Some(now));
        assert!(!rig.store.sidecar_dir("watch").exists());
    }
}
