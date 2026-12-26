use super::*;
use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};

pub(crate) struct FixtureProbes {
    pub(crate) role: Role,
    ownership_lost: bool,
    reads: usize,
    pub(crate) sample: Observation,
}

impl Probes for FixtureProbes {
    fn role(&mut self) -> Role {
        if self.ownership_lost && self.reads != 0 {
            return Role::Unknown;
        }
        self.role
    }

    fn observe(&mut self) -> Observation {
        self.reads += 1;
        self.sample
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Crash {
    BeforeWrite,
    BeforeFlush,
    AfterFlush,
    BeforeCall,
    AfterCall,
}

struct FakeManager<'a> {
    calls: &'a RefCell<Vec<Action>>,
    crash: Option<Crash>,
}

impl ServiceManager for FakeManager<'_> {
    fn request(&mut self, action: Action) -> RequestResult {
        assert_ne!(self.crash, Some(Crash::BeforeCall));
        self.calls.borrow_mut().push(action);
        assert_ne!(self.crash, Some(Crash::AfterCall));
        RequestResult::Submitted
    }
}

struct PowerLossStore<'a> {
    durable: &'a Cell<policy::Record>,
    pending: Option<policy::Record>,
    crash: Option<Crash>,
}

impl Store for PowerLossStore<'_> {
    fn record(&self) -> policy::Record {
        self.durable.get()
    }

    fn persist(&mut self, record: policy::Record) -> io::Result<()> {
        assert_ne!(self.crash, Some(Crash::BeforeWrite));
        self.pending = Some(record);
        assert_ne!(self.crash, Some(Crash::BeforeFlush));
        self.durable.set(self.pending.take().unwrap());
        assert_ne!(self.crash, Some(Crash::AfterFlush));
        Ok(())
    }
}

pub(crate) fn healthy(now: u64) -> FixtureProbes {
    FixtureProbes {
        role: Role::Primary,
        ownership_lost: false,
        reads: 0,
        sample: Observation {
            now,
            boot: 1,
            services: [Readiness::Passing; 5],
            service_restart_allowed: [true; 5],
            disk: Readiness::Passing,
            model: Readiness::Passing,
            window: RecoveryWindow::Ready,
            cache_reclaim_allowed: false,
            group_restart_allowed: false,
            model_safety: ModelSafety::UnsafeOrUnavailable,
            update_failure: None,
            rollback_allowed: false,
            reboot_allowed: false,
        },
    }
}

fn model_fault(now: u64) -> FixtureProbes {
    let mut probes = healthy(now);
    probes.sample.model = Readiness::Failed;
    probes.sample.model_safety = ModelSafety::FreshLowAndManualStartAllowed;
    probes.sample.reboot_allowed = true;
    probes
}

pub(crate) fn enabled() -> Settings {
    Settings::from_toml("[features]\nprimary_watchdog = true\n").unwrap()
}

fn run(
    durable: &Cell<policy::Record>,
    calls: &RefCell<Vec<Action>>,
    probes: &mut FixtureProbes,
    crash: Option<Crash>,
) -> Outcome {
    let mut store = PowerLossStore {
        durable,
        pending: None,
        crash,
    };
    let mut manager = FakeManager { calls, crash };
    // Each run opens a new view of durable state. Unflushed bytes disappear on power loss.
    tick_locked(&mut store, probes, &mut manager).unwrap()
}

fn crash_matrix(action: Action) {
    for crash in [
        Crash::BeforeWrite,
        Crash::BeforeFlush,
        Crash::AfterFlush,
        Crash::BeforeCall,
        Crash::AfterCall,
    ] {
        let durable = Cell::default();
        let calls = RefCell::default();
        let mut probes = model_fault(1);
        if action == Action::SoftwareReboot {
            probes = healthy(1);
            probes.sample.services[0] = Readiness::Failed;
            probes.sample.reboot_allowed = true;
            assert_eq!(
                run(&durable, &calls, &mut probes, None),
                Outcome::Requested(
                    Action::RestartService(Service::Web),
                    RequestResult::Submitted
                )
            );
            probes.sample.now += AFTER_SERVICE_S;
            calls.borrow_mut().clear();
        }
        let interrupted = catch_unwind(AssertUnwindSafe(|| {
            run(&durable, &calls, &mut probes, Some(crash));
        }));
        assert!(interrupted.is_err(), "{action:?} {crash:?}");
        assert_eq!(calls.borrow().len(), usize::from(crash == Crash::AfterCall));

        probes.sample.boot = 2;
        probes.sample.now += 1;
        run(&durable, &calls, &mut probes, None);
        probes.sample.now += AFTER_MODEL_S;
        run(&durable, &calls, &mut probes, None);
        probes.sample.now += 1;
        assert_eq!(run(&durable, &calls, &mut probes, None), Outcome::AlertOnly);
        let expected = match crash {
            Crash::AfterFlush | Crash::BeforeCall => 0,
            _ => 1,
        };
        assert_eq!(
            calls
                .borrow()
                .iter()
                .filter(|&&call| call == action)
                .count(),
            expected,
            "{action:?} {crash:?}"
        );
    }
}

#[test]
fn model_crash_matrix() {
    crash_matrix(Action::StartModel);
}

#[test]
fn reboot_crash_matrix() {
    crash_matrix(Action::SoftwareReboot);
}

pub(crate) fn ledger() -> (tempfile::TempDir, std::path::PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ledger");
    FileLedger::initialize_verified_install(&path).unwrap();
    (directory, path)
}

#[test]
fn primary_switch_on_acts_and_off_never_probes_or_acts() {
    let (_directory, path) = ledger();
    let calls = RefCell::default();
    let mut manager = FakeManager {
        calls: &calls,
        crash: None,
    };
    let mut probes = model_fault(1);
    for config in ["", "[features]\nprimary_watchdog = false"] {
        assert_eq!(
            tick(
                Settings::from_toml(config).unwrap(),
                &path,
                &mut probes,
                &mut manager
            ),
            Outcome::Idle
        );
    }
    assert_eq!(probes.reads, 0);
    assert!(calls.borrow().is_empty());
    assert_eq!(
        tick(enabled(), &path, &mut probes, &mut manager),
        Outcome::Requested(Action::StartModel, RequestResult::Submitted)
    );
}

#[test]
fn non_primary_and_unknown_ownership_are_idle() {
    let calls = RefCell::default();
    let mut manager = FakeManager {
        calls: &calls,
        crash: None,
    };
    let mut probes = model_fault(1);
    for role in [Role::NonPrimary, Role::Unknown] {
        probes.role = role;
        assert_eq!(
            tick(enabled(), Path::new("unused"), &mut probes, &mut manager),
            Outcome::Idle
        );
    }
    assert_eq!(probes.reads, 0);
    assert!(calls.borrow().is_empty());
}

#[test]
fn lost_ownership_spends_reservation_without_requesting() {
    let (_directory, path) = ledger();
    let calls = RefCell::default();
    let mut manager = FakeManager {
        calls: &calls,
        crash: None,
    };
    let mut probes = model_fault(1);
    probes.ownership_lost = true;
    assert_eq!(
        tick(enabled(), &path, &mut probes, &mut manager),
        Outcome::Idle
    );
    probes.ownership_lost = false;
    probes.sample.now += AFTER_MODEL_S;
    assert_eq!(
        tick(enabled(), &path, &mut probes, &mut manager),
        Outcome::AlertOnly
    );
    assert!(calls.borrow().is_empty());
}

#[test]
fn corrupt_slot_and_missing_ledger_fail_closed() {
    use std::fs::OpenOptions;
    use std::io::{Seek, SeekFrom, Write};

    let (_directory, path) = ledger();
    let calls = RefCell::default();
    let mut manager = FakeManager {
        calls: &calls,
        crash: None,
    };
    let mut probes = model_fault(1);
    assert_eq!(
        tick(enabled(), &path, &mut probes, &mut manager),
        Outcome::Requested(Action::StartModel, RequestResult::Submitted)
    );
    let mut file = OpenOptions::new().write(true).open(&path).unwrap();
    // Damage the newest slot's payload without damaging the header or previous slot.
    file.seek(SeekFrom::Start(1024 + 16)).unwrap();
    file.write_all(&[0]).unwrap();
    file.sync_all().unwrap();
    drop(file);
    probes.sample.now += AFTER_MODEL_S;
    assert_eq!(
        tick(enabled(), &path, &mut probes, &mut manager),
        Outcome::AlertOnly
    );
    std::fs::remove_file(&path).unwrap();
    assert_eq!(
        tick(enabled(), &path, &mut probes, &mut manager),
        Outcome::AlertOnly
    );
    assert!(!path.exists());
    assert_eq!(*calls.borrow(), [Action::StartModel]);
}

#[test]
fn overlapping_faults_and_competing_writers_share_the_same_allowance() {
    let (_directory, path) = ledger();
    let calls = RefCell::default();
    let mut manager = FakeManager {
        calls: &calls,
        crash: None,
    };
    let mut probes = model_fault(1);
    let lease = FileLedger::try_open(&path).unwrap();
    assert_eq!(
        tick(enabled(), &path, &mut probes, &mut manager),
        Outcome::LeaseBusy
    );
    assert_eq!(probes.reads, 0);
    drop(lease);

    assert_eq!(
        tick(enabled(), &path, &mut probes, &mut manager),
        Outcome::Requested(Action::StartModel, RequestResult::Submitted)
    );
    probes.sample.disk = Readiness::Failed;
    probes.sample.services[0] = Readiness::Failed;
    probes.sample.now += AFTER_MODEL_S;
    assert_eq!(
        tick(enabled(), &path, &mut probes, &mut manager),
        Outcome::Requested(
            Action::RestartService(Service::Web),
            RequestResult::Submitted
        )
    );
    probes.sample.now += AFTER_SERVICE_S;
    assert_eq!(
        tick(enabled(), &path, &mut probes, &mut manager),
        Outcome::Requested(Action::SoftwareReboot, RequestResult::Submitted)
    );
    probes.sample.boot += 1;
    probes.sample.services[1] = Readiness::Failed;
    probes.sample.now += 1;
    assert_eq!(
        tick(enabled(), &path, &mut probes, &mut manager),
        Outcome::AlertOnly
    );
    assert_eq!(
        *calls.borrow(),
        [
            Action::StartModel,
            Action::RestartService(Service::Web),
            Action::SoftwareReboot
        ]
    );
}

#[test]
fn ladder_waits_and_rollback_deadline_are_enforced() {
    // An age that is not known, as after a restart, is never in time.
    for (end, activated_at) in [
        (ROLLBACK_WINDOW_S, Some(0)),
        (ROLLBACK_WINDOW_S + 1, Some(0)),
        (ROLLBACK_WINDOW_S, None),
    ] {
        let in_time = end == ROLLBACK_WINDOW_S && activated_at.is_some();
        let durable = Cell::default();
        let calls = RefCell::default();
        let mut probes = healthy(end - AFTER_SERVICE_S - AFTER_GROUP_S - AFTER_CACHES_S);
        probes.sample.services[0] = Readiness::Failed;
        probes.sample.disk = Readiness::Failed;
        probes.sample.cache_reclaim_allowed = true;
        probes.sample.group_restart_allowed = true;
        probes.sample.rollback_allowed = true;
        probes.sample.reboot_allowed = true;
        probes.sample.update_failure = Some(UpdateFailure {
            generation: 7,
            activated_at,
        });
        for (action, wait) in [
            (Action::RestartService(Service::Web), AFTER_SERVICE_S),
            (Action::RestartGroup, AFTER_GROUP_S),
            (Action::ReclaimCaches, AFTER_CACHES_S),
        ] {
            assert_eq!(
                run(&durable, &calls, &mut probes, None),
                Outcome::Requested(action, RequestResult::Submitted)
            );
            probes.sample.now += wait - 1;
            assert_eq!(run(&durable, &calls, &mut probes, None), Outcome::Waiting);
            probes.sample.now += 1;
        }
        let expected = if in_time {
            Outcome::Requested(
                Action::Rollback {
                    update_generation: 7,
                },
                RequestResult::Submitted,
            )
        } else {
            Outcome::AlertOnly
        };
        assert_eq!(run(&durable, &calls, &mut probes, None), expected);
        if in_time {
            probes.sample.update_failure = None;
            probes.sample.now += AFTER_ROLLBACK_S - 1;
            assert_eq!(run(&durable, &calls, &mut probes, None), Outcome::Waiting);
            probes.sample.now += 1;
            assert_eq!(
                run(&durable, &calls, &mut probes, None),
                Outcome::Requested(Action::SoftwareReboot, RequestResult::Submitted)
            );
        }
    }
}

/// The owner's values as plain numbers, so that changing a constant fails here (spec W9).
#[test]
fn the_ruled_limits_waits_reset_and_reserves_hold() {
    let durable = Cell::default();
    let calls = RefCell::default();
    let mut probes = model_fault(1_000);
    probes.sample.services[0] = Readiness::Failed;
    probes.sample.disk = Readiness::Failed;
    probes.sample.cache_reclaim_allowed = true;
    probes.sample.group_restart_allowed = true;
    probes.sample.rollback_allowed = true;
    probes.sample.update_failure = Some(UpdateFailure {
        generation: 7,
        activated_at: Some(1_000),
    });
    // Every fault stays, so a step that had a second try would be asked for again.
    let rollback = Action::Rollback {
        update_generation: 7,
    };
    for (at, action) in [
        (1_000, Action::RestartService(Service::Web)),
        (1_015, Action::RestartGroup),
        (1_045, Action::ReclaimCaches),
        (1_105, Action::StartModel),
        (1_120, rollback),
        (1_240, Action::SoftwareReboot),
    ] {
        if at > 1_000 {
            probes.sample.now = at - 1;
            assert_eq!(run(&durable, &calls, &mut probes, None), Outcome::Waiting);
        }
        probes.sample.now = at;
        assert_eq!(
            run(&durable, &calls, &mut probes, None),
            Outcome::Requested(action, RequestResult::Submitted)
        );
    }
    probes.sample.now += 1;
    assert_eq!(run(&durable, &calls, &mut probes, None), Outcome::AlertOnly);
    assert_eq!(calls.borrow().len(), 6);

    // Ten minutes of passing checks close the incident, and not a second less.
    let mut passing = healthy(2_000);
    for now in (2_000..2_600).step_by(30).chain([2_599]) {
        passing.sample.now = now;
        assert_eq!(run(&durable, &calls, &mut passing, None), Outcome::Healthy);
    }
    passing.sample.now = 2_600;
    assert_eq!(
        run(&durable, &calls, &mut passing, None),
        Outcome::Recovered
    );

    assert_eq!(service::MEMORY_BYTES, 16_777_216);
    let (_directory, path) = ledger();
    assert_eq!(std::fs::metadata(path).unwrap().len(), 2_048);
}

#[test]
fn a_running_manual_update_defers_the_next_step_and_the_reset() {
    let durable = Cell::default();
    let calls = RefCell::default();
    let mut fault = healthy(1_000);
    fault.sample.services[0] = Readiness::Failed;
    fault.sample.group_restart_allowed = true;
    run(&durable, &calls, &mut fault, None);

    // The group restart is due at 1015. The update holds it back and spends nothing.
    let before = durable.get();
    fault.sample.window = RecoveryWindow::ManualUpdate;
    for now in [1_015, 1_500] {
        fault.sample.now = now;
        assert_eq!(run(&durable, &calls, &mut fault, None), Outcome::Waiting);
    }
    assert_eq!(durable.get(), before);
    fault.sample.window = RecoveryWindow::Ready;
    fault.sample.now = 1_501;
    assert_eq!(
        run(&durable, &calls, &mut fault, None),
        Outcome::Requested(Action::RestartGroup, RequestResult::Submitted)
    );

    // Passing checks before the update do not count: the ten minutes start again after it, also
    // when the update was shorter than the longest gap between samples.
    let mut passing = healthy(2_000);
    assert_eq!(run(&durable, &calls, &mut passing, None), Outcome::Healthy);
    passing.sample.window = RecoveryWindow::ManualUpdate;
    passing.sample.now = 2_010;
    assert_eq!(run(&durable, &calls, &mut passing, None), Outcome::Waiting);
    passing.sample.window = RecoveryWindow::Ready;
    for now in (2_020..2_620).step_by(30) {
        passing.sample.now = now;
        assert_eq!(run(&durable, &calls, &mut passing, None), Outcome::Healthy);
    }
    passing.sample.now = 2_619;
    assert_eq!(run(&durable, &calls, &mut passing, None), Outcome::Healthy);
    passing.sample.now = 2_620;
    assert_eq!(
        run(&durable, &calls, &mut passing, None),
        Outcome::Recovered
    );
}

#[test]
fn suspended_windows_do_not_latch_faults() {
    for window in [
        RecoveryWindow::OrdinaryRecovery,
        RecoveryWindow::ManualUpdate,
        RecoveryWindow::Unknown,
    ] {
        let durable = Cell::default();
        let calls = RefCell::default();
        let mut probes = model_fault(1);
        probes.sample.window = window;
        probes.sample.services[1] = Readiness::Failed;
        assert_eq!(run(&durable, &calls, &mut probes, None), Outcome::Waiting);
        assert_eq!(durable.get(), policy::Record::default());

        let mut passing = healthy(2);
        passing.sample.services[1] = Readiness::Disabled;
        assert_eq!(run(&durable, &calls, &mut passing, None), Outcome::Healthy);
        assert!(calls.borrow().is_empty());
    }
}

#[test]
fn unsafe_or_spent_model_start_cannot_authorize_escalation() {
    for safety in [
        ModelSafety::UnsafeOrUnavailable,
        ModelSafety::FreshLowAndManualStartAllowed,
    ] {
        let durable = Cell::default();
        let calls = RefCell::default();
        let mut probes = model_fault(1);
        probes.sample.model_safety = safety;
        probes.sample.group_restart_allowed = true;
        probes.sample.rollback_allowed = true;
        probes.sample.update_failure = Some(UpdateFailure {
            activated_at: Some(0),
            generation: 1,
        });
        if safety == ModelSafety::FreshLowAndManualStartAllowed {
            assert_eq!(
                run(&durable, &calls, &mut probes, None),
                Outcome::Requested(Action::StartModel, RequestResult::Submitted)
            );
            probes.sample.now += AFTER_MODEL_S;
        }
        assert_eq!(run(&durable, &calls, &mut probes, None), Outcome::AlertOnly);
        assert!(
            calls
                .borrow()
                .iter()
                .all(|&action| action == Action::StartModel)
        );
    }
}

#[test]
fn disk_fault_can_only_reclaim_caches() {
    for can_reclaim in [false, true] {
        let durable = Cell::default();
        let calls = RefCell::default();
        let mut probes = healthy(1);
        probes.sample.disk = Readiness::Failed;
        probes.sample.cache_reclaim_allowed = can_reclaim;
        probes.sample.reboot_allowed = true;
        probes.sample.group_restart_allowed = true;
        if can_reclaim {
            probes.sample.model = Readiness::Unknown;
            assert_eq!(
                run(&durable, &calls, &mut probes, None),
                Outcome::Requested(Action::ReclaimCaches, RequestResult::Submitted)
            );
            probes.sample.now += AFTER_CACHES_S;
            probes.sample.model = Readiness::Passing;
        }
        assert_eq!(run(&durable, &calls, &mut probes, None), Outcome::AlertOnly);
        assert_eq!(calls.borrow().len(), usize::from(can_reclaim));
    }
}

#[test]
fn unrelated_unknown_or_loading_components_allow_service_repair_and_clear() {
    for model in [Readiness::Passing, Readiness::Unknown, Readiness::Starting] {
        let durable = Cell::default();
        let calls = RefCell::default();
        let mut probes = healthy(1);
        probes.sample.services[0] = Readiness::Failed;
        probes.sample.services[1] = Readiness::Unknown;
        probes.sample.disk = Readiness::Unknown;
        probes.sample.model = model;
        assert_eq!(
            run(&durable, &calls, &mut probes, None),
            Outcome::Requested(
                Action::RestartService(Service::Web),
                RequestResult::Submitted
            )
        );

        probes.sample.services[0] = Readiness::Passing;
        probes.sample.now = 2;
        for elapsed in (0..RECOVERY_S).step_by(MAX_SAMPLE_GAP_S as usize) {
            probes.sample.now = 2 + elapsed;
            assert_eq!(run(&durable, &calls, &mut probes, None), Outcome::Healthy);
        }
        probes.sample.now = 2 + RECOVERY_S;
        assert_eq!(run(&durable, &calls, &mut probes, None), Outcome::Recovered);
        assert_eq!(*calls.borrow(), [Action::RestartService(Service::Web)]);
    }
}

#[test]
fn passive_idle_and_reset_allow_service_repair_and_incident_clear() {
    use ragon_node_monitor::{Config, State, host::*, liveness::Liveness};
    use std::time::Duration;

    struct MetricsHost(u64);
    impl Host for MetricsHost {
        fn http_get(&self, _: u16, path: &str, _: Duration) -> io::Result<HttpResponse> {
            assert_eq!(path, "/metrics");
            Ok(HttpResponse {
                status: 200,
                body: format!(
                    "sglang:generation_tokens_total {}\nsglang:num_running_reqs 0\nsglang:num_queue_reqs 0\n",
                    self.0
                ),
                elapsed: Duration::ZERO,
            })
        }

        fn http_post(&self, _: u16, _: &str, _: &str, _: Duration) -> io::Result<HttpResponse> {
            panic!("passive liveness requested a completion");
        }

        fn read_file(&self, _: &str) -> io::Result<String> {
            unreachable!()
        }
        fn read_regular_file(&self, _: &str, _: usize) -> io::Result<String> {
            unreachable!()
        }
        fn run(&self, _: &str, _: &[&str], _: Duration) -> io::Result<CmdOutput> {
            unreachable!()
        }
        fn statvfs(&self, _: &str) -> io::Result<FsStat> {
            unreachable!()
        }
        fn home(&self) -> Option<String> {
            unreachable!()
        }
        fn read_head(&self, _: &str, _: usize) -> io::Result<(Vec<u8>, u64)> {
            unreachable!()
        }
        fn list_dir(&self, _: &str) -> io::Result<Vec<String>> {
            unreachable!()
        }
        fn open_backup_tree(&self, _: &str, _: &str) -> io::Result<Box<dyn BackupTree + '_>> {
            unreachable!()
        }
        fn now_unix(&self) -> u64 {
            unreachable!()
        }
        fn psi_trigger_armable(&self) -> io::Result<()> {
            unreachable!()
        }
    }

    let config = Config::default();
    let mut liveness = Liveness::default();
    let mut readiness = |tokens, now| match liveness
        .sample_passive(&MetricsHost(tokens), &config, now)
        .state
    {
        State::Ok => Readiness::Passing,
        State::Off => Readiness::Disabled,
        State::Down => Readiness::Failed,
        State::Unknown | State::Degraded => Readiness::Unknown,
    };
    let durable = Cell::default();
    let calls = RefCell::default();
    let mut probes = model_fault(1);
    // Latch both faults so clearing requires passing evidence for the model.
    probes.sample.services[0] = Readiness::Failed;
    assert_eq!(
        run(&durable, &calls, &mut probes, None),
        Outcome::Requested(
            Action::RestartService(Service::Web),
            RequestResult::Submitted
        )
    );

    probes.sample.services[0] = Readiness::Passing;
    for elapsed in (0..=RECOVERY_S).step_by(MAX_SAMPLE_GAP_S as usize) {
        let now = 2 + elapsed;
        let tokens = if elapsed == 0 { 40 } else { 1 };
        probes.sample.now = now;
        probes.sample.model = readiness(tokens, now);
        let expected = if elapsed == RECOVERY_S {
            Outcome::Recovered
        } else {
            Outcome::Healthy
        };
        assert_eq!(run(&durable, &calls, &mut probes, None), expected);
    }
    assert_eq!(*calls.borrow(), [Action::RestartService(Service::Web)]);
}

#[test]
fn healthy_idle_ticks_do_not_write_the_ledger() {
    let durable = Cell::default();
    let calls = RefCell::default();
    for now in [1, 2, 20] {
        let mut probes = healthy(now);
        // Any persist attempt fails before writing.
        assert_eq!(
            run(&durable, &calls, &mut probes, Some(Crash::BeforeWrite)),
            Outcome::Healthy
        );
    }
    assert!(calls.borrow().is_empty());
}

#[test]
fn sustained_passing_checks_clear_the_incident() {
    let durable = Cell::default();
    let calls = RefCell::default();
    let mut fault = model_fault(1);
    run(&durable, &calls, &mut fault, None);
    let mut passing = healthy(2);
    assert_eq!(run(&durable, &calls, &mut passing, None), Outcome::Healthy);
    passing.sample.now += RECOVERY_S;
    assert_eq!(run(&durable, &calls, &mut passing, None), Outcome::Healthy);
    for _ in 0..(RECOVERY_S / MAX_SAMPLE_GAP_S - 1) {
        passing.sample.now += MAX_SAMPLE_GAP_S;
        assert_eq!(run(&durable, &calls, &mut passing, None), Outcome::Healthy);
    }
    passing.sample.now += MAX_SAMPLE_GAP_S;
    passing.sample.boot += 1;
    assert_eq!(run(&durable, &calls, &mut passing, None), Outcome::Healthy);
    let mut disabled = passing.sample;
    disabled.model = Readiness::Disabled;
    for _ in 0..=RECOVERY_S / MAX_SAMPLE_GAP_S {
        disabled.now += MAX_SAMPLE_GAP_S;
        let mut sample = healthy(disabled.now);
        sample.sample = disabled;
        assert_eq!(run(&durable, &calls, &mut sample, None), Outcome::Waiting);
    }
    passing.sample.now = disabled.now;
    assert_eq!(run(&durable, &calls, &mut passing, None), Outcome::Healthy);
    let since = passing.sample.now;
    for now in since + 1..since + RECOVERY_S {
        passing.sample.now = now;
        assert_eq!(run(&durable, &calls, &mut passing, None), Outcome::Healthy);
    }
    passing.sample.now += 1;
    assert_eq!(
        run(&durable, &calls, &mut passing, None),
        Outcome::Recovered
    );
    fault.sample.now = passing.sample.now + 1;
    fault.sample.boot = passing.sample.boot;
    assert_eq!(
        run(&durable, &calls, &mut fault, None),
        Outcome::Requested(Action::StartModel, RequestResult::Submitted)
    );
    assert_eq!(*calls.borrow(), [Action::StartModel, Action::StartModel]);
}

#[test]
fn clock_rollback_latches_alert_only_across_restarts() {
    let durable = Cell::default();
    let calls = RefCell::default();
    let mut probes = model_fault(20);
    assert_eq!(
        run(&durable, &calls, &mut probes, None),
        Outcome::Requested(Action::StartModel, RequestResult::Submitted)
    );
    probes.sample.now = 10;
    assert_eq!(run(&durable, &calls, &mut probes, None), Outcome::AlertOnly);
    probes.sample.now = 100;
    assert_eq!(run(&durable, &calls, &mut probes, None), Outcome::AlertOnly);
    assert_eq!(*calls.borrow(), [Action::StartModel]);
}

#[test]
fn the_complete_ladder_fits_the_durable_ledger() {
    let (_directory, path) = ledger();
    let calls = RefCell::default();
    let mut manager = FakeManager {
        calls: &calls,
        crash: None,
    };
    let mut probes = model_fault(u64::MAX - ROLLBACK_WINDOW_S);
    probes.sample.disk = Readiness::Failed;
    probes.sample.cache_reclaim_allowed = true;
    probes.sample.group_restart_allowed = true;
    probes.sample.rollback_allowed = true;
    probes.sample.services[0] = Readiness::Failed;
    probes.sample.update_failure = Some(UpdateFailure {
        generation: u64::MAX,
        activated_at: Some(probes.sample.now),
    });

    for (action, wait) in [
        (Action::RestartService(Service::Web), AFTER_SERVICE_S),
        (Action::RestartGroup, AFTER_GROUP_S),
        (Action::ReclaimCaches, AFTER_CACHES_S),
        (Action::StartModel, AFTER_MODEL_S),
        (
            Action::Rollback {
                update_generation: u64::MAX,
            },
            AFTER_ROLLBACK_S,
        ),
        (Action::SoftwareReboot, 0),
    ] {
        assert_eq!(
            tick(enabled(), &path, &mut probes, &mut manager),
            Outcome::Requested(action, RequestResult::Submitted)
        );
        probes.sample.now += wait;
    }
    assert_eq!(
        tick(enabled(), &path, &mut probes, &mut manager),
        Outcome::AlertOnly
    );
    assert_eq!(calls.borrow().len(), 6);
}

/// Look 4 of tracker #269: the program is what the next try runs, so it goes last, and only when the rest went.
#[test]
fn an_uninstall_that_left_something_can_be_run_again() {
    use std::io::{Error, ErrorKind};
    let scratch = tempfile::tempdir().unwrap();
    let program = scratch.path().join("program");
    let folder = scratch.path().join("folder");
    std::fs::write(&program, "").unwrap();
    let remove = || std::fs::remove_file(&program);
    // A file in its place cannot be removed as a folder, by root neither.
    std::fs::write(&folder, "").unwrap();
    let left = crate::take_back(Ok(()), Some(&folder), remove).unwrap_err();
    assert_eq!(left.kind(), ErrorKind::NotADirectory);
    assert!(program.exists(), "with the folder still there");
    std::fs::remove_file(&folder).unwrap();
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("key"), "").unwrap();
    let service = Err(Error::other("bootout failed"));
    assert!(crate::take_back(service, Some(&folder), remove).is_err());
    assert!(program.exists(), "with the service still there");
    assert!(!folder.exists(), "all of it is tried");
    crate::take_back(Ok(()), Some(&folder), remove).unwrap();
    assert!(!program.exists());
    // Without --purge the folder stays, and does not keep the program.
    std::fs::write(&program, "").unwrap();
    std::fs::create_dir(&folder).unwrap();
    crate::take_back(Ok(()), None, remove).unwrap();
    assert!(!program.exists() && folder.exists());
}
