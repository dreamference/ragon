//! #198: a failed update from the watchdog's first sample to the previous version, with the real
//! ledger, the real rollback and a stand-in for the services.

#[path = "../../update-rollback/tests/support/mod.rs"]
mod support;

use ragon_primary_watchdog::rollback::{self, Rescue};
use ragon_primary_watchdog::*;
use std::path::{Path, PathBuf};
use support::{Machine, N, N1};

const WEB: Action = Action::RestartService(Service::Web);

/// The watchdog of one primary whose web service does not start after the update to N1.
struct Primary {
    machine: Machine,
    ledger: PathBuf,
    rollback_enabled: bool,
    /// Whether the web service was ready once since the update.
    was_ready: bool,
    /// Both clocks of the machine when N1 was installed.
    installed: (u64, u64),
    calls: Vec<Action>,
}

struct Program<'a>(&'a mut Machine, bool);

impl Rescue for Program<'_> {
    fn installed(&mut self) -> bool {
        true
    }
    fn run(&mut self, arguments: &[&str]) -> Option<(i32, String)> {
        Some(self.0.cli(self.1, arguments, None))
    }
}

struct Sample(Observation);

impl Probes for Sample {
    fn role(&mut self) -> Role {
        Role::Primary
    }
    fn observe(&mut self) -> Observation {
        self.0
    }
}

struct Manager<'a>(&'a mut Primary);

impl ServiceManager for Manager<'_> {
    fn request(&mut self, action: Action) -> RequestResult {
        self.0.calls.push(action);
        match action {
            Action::Rollback { update_generation } => rollback::request(
                &mut Program(&mut self.0.machine, self.0.rollback_enabled),
                update_generation,
            ),
            // The softer steps run and do not help.
            _ => RequestResult::Submitted,
        }
    }
}

impl Primary {
    fn new(root: &Path) -> Self {
        let mut machine = Machine::new(root);
        machine.no_model = true;
        assert_eq!(
            machine.update(true, N1),
            Ok(ragon_update_rollback::Outcome::Done)
        );
        machine.sick.insert(N1.into());
        let installed = (machine.now.unwrap(), machine.elapsed.unwrap());
        let ledger = root.join("ledger");
        FileLedger::initialize_verified_install(&ledger).unwrap();
        Self {
            machine,
            ledger,
            rollback_enabled: true,
            was_ready: false,
            installed,
            calls: Vec::new(),
        }
    }

    fn sample(&mut self, age: u64) -> Observation {
        let now = self.installed.0 + age;
        self.machine.now = Some(now);
        self.machine.elapsed = Some(self.installed.1 + age * 1000);
        let mut services = [Readiness::Passing; 5];
        if !ragon_update_rollback::Host::healthy(&mut self.machine) {
            services[0] = Readiness::Failed;
        }
        Observation {
            now,
            boot: 1,
            services,
            service_restart_allowed: [true; 5],
            disk: Readiness::Passing,
            model: Readiness::Disabled,
            window: RecoveryWindow::Ready,
            cache_reclaim_allowed: false,
            group_restart_allowed: true,
            model_safety: ModelSafety::UnsafeOrUnavailable,
            update_failure: None,
            rollback_allowed: false,
            reboot_allowed: false,
        }
    }

    /// One tick, `age` seconds after the update.
    fn tick(&mut self, age: u64, on: bool) -> Outcome {
        let mut sample = self.sample(age);
        let mut rescue = Program(&mut self.machine, self.rollback_enabled);
        rollback::observe(&mut sample, !self.was_ready, &mut rescue);
        let settings = Settings {
            primary_watchdog: on,
        };
        let ledger = self.ledger.clone();
        loop {
            // A program that another test starts can hold a copy of the ledger's lock for a moment.
            match tick(settings, &ledger, &mut Sample(sample), &mut Manager(self)) {
                Outcome::LeaseBusy => std::thread::yield_now(),
                outcome => return outcome,
            }
        }
    }

    /// The two softer steps, so that the next one is due at `age`.
    fn softer_steps(&mut self, age: u64) {
        let start = age - AFTER_SERVICE_S - AFTER_GROUP_S;
        assert_eq!(
            self.tick(start, true),
            Outcome::Requested(WEB, RequestResult::Submitted)
        );
        assert_eq!(self.tick(age - AFTER_GROUP_S - 1, true), Outcome::Waiting);
        assert_eq!(
            self.tick(age - AFTER_GROUP_S, true),
            Outcome::Requested(Action::RestartGroup, RequestResult::Submitted)
        );
        assert_eq!(self.tick(age - 1, true), Outcome::Waiting);
        self.machine.assert_installed(N1, &[N, N1]);
    }

    fn history(&self) -> History {
        loop {
            match FileLedger::try_open(&self.ledger) {
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::yield_now()
                }
                ledger => return ledger.unwrap().history(),
            }
        }
    }

    fn rollbacks(&self) -> usize {
        let is = |action: &&Action| matches!(action, Action::Rollback { .. });
        self.calls.iter().filter(is).count()
    }
}

/// The watchdog links no part of the rollback, so its copy of the ruled window is compared here.
#[test]
fn both_programs_use_the_same_window() {
    assert_eq!(ROLLBACK_WINDOW_S, ragon_update_rollback::WATCHDOG_WINDOW_S);
}

#[test]
fn without_an_answer_no_repair_starts_and_a_machine_without_rollback_is_unchanged() {
    struct Says(bool, Option<(i32, String)>);
    impl Rescue for Says {
        fn installed(&mut self) -> bool {
            self.0
        }
        fn run(&mut self, _: &[&str]) -> Option<(i32, String)> {
            self.1.clone()
        }
    }
    let seen = |installed: bool, answer: Option<(i32, &str)>| {
        let root = tempfile::tempdir().unwrap();
        let mut sample = Primary::new(root.path()).sample(60);
        let answer = answer.map(|(code, text)| (code, text.to_owned()));
        rollback::observe(&mut sample, true, &mut Says(installed, answer));
        assert_eq!(
            (sample.update_failure, sample.rollback_allowed),
            (None, false)
        );
        sample.window
    };
    for unusable in [
        None,
        Some((1, "{\"state\":\"none\"}")),
        Some((0, "")),
        Some((0, "{}")),
    ] {
        assert_eq!(
            seen(true, unusable),
            RecoveryWindow::Unknown,
            "{unusable:?}"
        );
    }
    assert_eq!(
        seen(true, Some((0, "{\"state\":\"none\"}"))),
        RecoveryWindow::Ready
    );
    // As every machine today: no such program, and a failed service is repaired as before.
    assert_eq!(seen(false, None), RecoveryWindow::Ready);
}

#[test]
fn a_failed_update_is_undone_after_the_softer_steps_and_the_incident_survives() {
    for age in [60, ROLLBACK_WINDOW_S - 1, ROLLBACK_WINDOW_S] {
        let root = tempfile::tempdir().unwrap();
        let mut primary = Primary::new(root.path());
        primary.softer_steps(age);
        let before = primary.history();
        assert!(matches!(
            primary.tick(age, true),
            Outcome::Requested(Action::Rollback { .. }, RequestResult::Submitted)
        ));
        primary.machine.assert_installed(N, &[N]);

        let after = primary.history();
        assert!(after.incident_open);
        assert_eq!(after.episode, before.episode);
        assert_eq!(after.actions[..2], before.actions[..]);
        assert_eq!(after.actions.len(), 3);

        // The previous version runs: ten healthy minutes close the same incident.
        let mut last = Outcome::Waiting;
        for sample in 0..=RECOVERY_S / MAX_SAMPLE_GAP_S {
            last = primary.tick(age + 1 + sample * MAX_SAMPLE_GAP_S, true);
        }
        assert_eq!(last, Outcome::Recovered);
        assert_eq!(primary.history().episode, before.episode);
        assert_eq!(primary.calls.len(), 3);
    }
}

#[test]
fn one_tick_after_the_deadline_it_only_alerts() {
    let root = tempfile::tempdir().unwrap();
    let mut primary = Primary::new(root.path());
    primary.softer_steps(ROLLBACK_WINDOW_S + 1);
    for later in [1, 2, 9999] {
        assert_eq!(
            primary.tick(ROLLBACK_WINDOW_S + later, true),
            Outcome::AlertOnly
        );
    }
    primary.machine.assert_installed(N1, &[N, N1]);
    assert_eq!(primary.rollbacks(), 0);
}

/// The wall clock is set back while the watchdog waits, or the machine was started again: its own clock
/// cannot say how old the update is, so the age comes from `ragon-rescue`.
#[test]
fn the_age_of_an_update_does_not_come_from_the_wall_clock() {
    let seen = |change: &dyn Fn(&mut Machine)| {
        let root = tempfile::tempdir().unwrap();
        let mut primary = Primary::new(root.path());
        let mut sample = primary.sample(60);
        change(&mut primary.machine);
        let mut rescue = Program(&mut primary.machine, true);
        rollback::observe(&mut sample, true, &mut rescue);
        let at = sample.update_failure.unwrap().activated_at;
        (at.map(|at| sample.now - at), sample.rollback_allowed)
    };
    assert_eq!(seen(&|_| ()), (Some(60), true));
    // 35 minutes have passed, and the clock on the wall shows one.
    let set_back = |machine: &mut Machine| {
        machine.at_age(35 * 60 * 1000);
        machine.now = Some(machine.record().activated + 60);
    };
    assert_eq!(seen(&set_back), (Some(35 * 60), false));
    // A part of a second after the deadline is after it.
    assert_eq!(
        seen(&|machine| machine.at_age(ROLLBACK_WINDOW_S * 1000 + 1)),
        (Some(ROLLBACK_WINDOW_S + 1), false)
    );
    assert_eq!(seen(&|machine| machine.boot()), (None, false));
}

/// The sample was in time, the transaction was not: the rescue program refuses, and once only.
#[test]
fn a_rollback_that_is_late_in_the_transaction_changes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let mut primary = Primary::new(root.path());
    primary.softer_steps(ROLLBACK_WINDOW_S);
    let late = |machine: &mut Machine| machine.pass(1000);
    primary.machine.meanwhile = Some((ragon_update_rollback::State::Held, late));
    assert!(matches!(
        primary.tick(ROLLBACK_WINDOW_S, true),
        Outcome::Requested(Action::Rollback { .. }, RequestResult::Refused)
    ));
    for later in 1..=AFTER_ROLLBACK_S {
        primary.tick(ROLLBACK_WINDOW_S + later, true);
    }
    assert_eq!(
        primary.tick(ROLLBACK_WINDOW_S + 999, true),
        Outcome::AlertOnly
    );
    primary.machine.assert_installed(N1, &[N, N1]);
    assert_eq!(primary.rollbacks(), 1);
    assert_eq!(primary.machine.alerts.len(), 1);
}

#[test]
fn either_switch_off_means_no_rollback() {
    let root = tempfile::tempdir().unwrap();
    let mut primary = Primary::new(root.path());
    for age in [0, 15, 45, 60, 600] {
        assert_eq!(primary.tick(age, false), Outcome::Idle);
    }
    assert_eq!(primary.calls, []);
    assert_eq!(primary.history(), History::default());

    primary.rollback_enabled = false;
    primary.softer_steps(700);
    assert_eq!(primary.tick(700, true), Outcome::AlertOnly);
    assert_eq!(primary.rollbacks(), 0);
    primary.machine.assert_installed(N1, &[N, N1]);
}

#[test]
fn without_proof_or_without_a_way_back_no_rollback_is_requested() {
    let alerts_only = |change: &dyn Fn(&mut Primary)| {
        let root = tempfile::tempdir().unwrap();
        let mut primary = Primary::new(root.path());
        change(&mut primary);
        primary.softer_steps(60);
        assert_eq!(primary.tick(60, true), Outcome::AlertOnly);
        assert_eq!(primary.rollbacks(), 0);
        primary.machine.assert_installed(N1, &[N, N1]);
    };
    // The service was ready after the update, so its fault is not a failed start.
    alerts_only(&|primary| primary.was_ready = true);
    // The previous version would load the model.
    alerts_only(&|primary| primary.machine.no_model = false);
    // The one attempt of this update is spent, although the incident is a new one.
    alerts_only(&|primary| {
        primary.machine.job = Some("a job is running".into());
        assert!(primary.machine.watchdog(true).is_err());
        primary.machine.job = None;
    });
    // A file of the previous version is damaged.
    alerts_only(&|primary| {
        let file = primary.machine.layout.generation(N).join("ragon");
        #[cfg(unix)]
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        std::fs::write(file, "damaged").unwrap();
    });
}

/// Repair waits while a version changes or while the record cannot be read.
#[test]
fn an_unfinished_or_unreadable_record_suspends_every_repair() {
    let root = tempfile::tempdir().unwrap();
    let mut primary = Primary::new(root.path());
    let path = primary.machine.layout.record();
    let good = std::fs::read(&path).unwrap();
    let text = String::from_utf8(good.clone()).unwrap();
    for bad in [
        text.replace("\"state\": \"stable\"", "\"state\": \"leaving\""),
        text.replace("\"state\": \"stable\"", "\"state\": \"repair\""),
        text.replace("\"state\": \"stable\"", "\"state\": \"adopting\""),
        text.replace("\"state\": \"stable\"", "\"state\": \"kept\""),
        "{".into(),
    ] {
        assert_ne!(bad, text);
        std::fs::write(&path, bad).unwrap();
        assert_eq!(primary.tick(60, true), Outcome::Waiting);
    }
    assert_eq!(primary.calls, []);
    // After a set-up that failed the copy runs, and nothing is unfinished: it is repaired as any other.
    let fallback = text.replace("\"state\": \"stable\"", "\"state\": \"fallback\"");
    std::fs::write(&path, fallback).unwrap();
    let mut sample = primary.sample(60);
    rollback::observe(&mut sample, true, &mut Program(&mut primary.machine, true));
    assert_eq!(sample.window, RecoveryWindow::Ready);
    assert_eq!(
        (sample.update_failure, sample.rollback_allowed),
        (None, false)
    );
    std::fs::write(&path, good).unwrap();
    assert_eq!(
        primary.tick(60, true),
        Outcome::Requested(WEB, RequestResult::Submitted)
    );
}
