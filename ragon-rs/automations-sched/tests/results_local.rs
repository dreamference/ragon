//! The scheduler's own results (skipped, refused) and the air gap (§4.10).

use std::collections::BTreeMap;

use ragon_automations::{AutomationCreate, AutomationFile, AutomationKind, AutomationStatus, AutomationStore, RunRecord, Sidecar};
use ragon_automations_sched::engine::{Control, Machine, Scheduler, Settings};

/// 2026-12-01T00:00:00Z.
const T0: i64 = 1_796_083_200_000;

/// A machine that a benchmark holds.
struct Held {
    airgapped: Option<bool>,
}

impl Machine for Held {
    fn airgapped(&self, file: Option<&AutomationFile>) -> bool {
        self.airgapped.unwrap_or_else(|| Unknown.airgapped(file))
    }
    fn running(&self, _night: bool) -> usize {
        0
    }
    fn automation_running(&self, _id: &str) -> bool {
        false
    }
    fn benchmark(&self) -> Option<String> {
        Some("a SWE-bench run".to_string())
    }
    fn model_up(&self) -> bool {
        true
    }
    fn project_problem(&self, _file: &AutomationFile) -> Option<String> {
        None
    }
    fn start(&mut self, _file: &AutomationFile, _sidecar: &Sidecar, _record: &RunRecord, _project_index: usize) -> Result<(), String> {
        unreachable!("a benchmark holds the machine")
    }
}

/// A machine that says nothing about the air gap.
struct Unknown;

impl Machine for Unknown {
    fn running(&self, _night: bool) -> usize {
        0
    }
    fn automation_running(&self, _id: &str) -> bool {
        false
    }
    fn benchmark(&self) -> Option<String> {
        None
    }
    fn model_up(&self) -> bool {
        false
    }
    fn project_problem(&self, _file: &AutomationFile) -> Option<String> {
        None
    }
    fn start(&mut self, _file: &AutomationFile, _sidecar: &Sidecar, _record: &RunRecord, _project_index: usize) -> Result<(), String> {
        unreachable!("never asked to")
    }
}

#[test]
fn a_skipped_run_goes_to_a_messenger_only_when_the_machine_was_off_the_air_gap() {
    let dir = tempfile::TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    let file = AutomationFile::new(
        AutomationCreate {
            id: Some("watch".to_string()),
            kind: AutomationKind::Cron,
            name: "watch".to_string(),
            prompt: "Check the build.".to_string(),
            status: AutomationStatus::Active,
            rrule: "RRULE:FREQ=HOURLY;INTERVAL=1".to_string(),
            cwds: Vec::new(),
            model: None,
            reasoning_effort: None,
            target_thread_id: None,
            destination: None,
            extra: BTreeMap::new(),
        },
        T0,
    )
    .unwrap();
    store.create(&file, None).unwrap();
    let mut scheduler = Scheduler::new(store.clone(), Settings::new("box-a", "UTC"));
    let control = Control::default();
    for (n, (airgapped, eligible)) in [(Some(true), false), (Some(false), true), (None, false)].into_iter().enumerate() {
        let run = format!("run-{n}");
        control.request_run("watch", &run);
        scheduler.tick(&mut Held { airgapped }, &control, T0 + 60_000 * (n as i64 + 1)).unwrap();
        assert_eq!(store.load_run("watch", &run).unwrap().report_eligible, eligible, "{airgapped:?}");
    }
}
