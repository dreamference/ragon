//! #198 and R3 in §8 of the spec: the watchdog's rollback before, at and after its deadline.

mod support;

use ragon_update_rollback::{Outcome, State, WATCHDOG_WINDOW_S};
use std::cell::Cell;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use support::{Machine, N, N1, N2, at_every_point};

/// N1 was installed, never started, and `age` seconds have passed.
fn failed(root: &std::path::Path, age: u64) -> Machine {
    let mut machine = Machine::new(root);
    machine.no_model = true;
    assert_eq!(machine.update(true, N1), Ok(Outcome::Done));
    machine.sick.insert(N1.into());
    machine.now = Some(machine.record().activated + age);
    machine.log.clear();
    machine
}

/// The request changes nothing, stops nothing and alerts once.
fn only_alerts(machine: &mut Machine, word: &str) {
    let update = machine.record().installed.number().unwrap();
    only_alerts_for(machine, update, true, word);
}

fn only_alerts_for(machine: &mut Machine, update: u64, enabled: bool, word: &str) {
    let files = machine.files();
    machine.alerts.clear();
    let why = machine.watchdog_for(update, enabled).unwrap_err();
    assert!(why.contains(word), "{why:?} does not name {word:?}");
    assert_eq!(machine.files(), files);
    assert_eq!(machine.log, Vec::<String>::new());
    assert_eq!(machine.alerts.len(), 1, "{:?}", machine.alerts);
    assert!(machine.alerts[0].contains(word), "{:?}", machine.alerts);
}

#[test]
fn it_goes_back_until_the_deadline_and_not_one_tick_later() {
    for age in [0, WATCHDOG_WINDOW_S - 1, WATCHDOG_WINDOW_S] {
        let root = tempfile::tempdir().unwrap();
        let mut machine = failed(root.path(), age);
        assert_eq!(machine.watchdog(true), Ok(Outcome::Done), "after {age} s");
        machine.assert_installed(N, &[N]);
        assert_eq!(machine.record().asked_by, "watchdog");
        assert!(machine.alerts.is_empty(), "{:?}", machine.alerts);
    }
    let root = tempfile::tempdir().unwrap();
    let mut machine = failed(root.path(), WATCHDOG_WINDOW_S + 1);
    only_alerts(&mut machine, "is over");
    machine.assert_installed(N1, &[N, N1]);
}

/// R3: the time read before a write says nothing about when the write was on the disk.
#[test]
fn a_write_that_ends_after_the_deadline_permits_nothing() {
    for state in [State::Claimed, State::Held] {
        for (age, in_time) in [(WATCHDOG_WINDOW_S - 1, true), (WATCHDOG_WINDOW_S, false)] {
            let root = tempfile::tempdir().unwrap();
            let mut machine = failed(root.path(), age);
            machine.slow = Some((state, 1));
            let result = machine.watchdog(true);
            if in_time {
                assert_eq!(result, Ok(Outcome::Done), "{state:?}");
                machine.assert_installed(N, &[N]);
                continue;
            }
            assert!(result.unwrap_err().contains("is over"), "{state:?}");
            assert_eq!(machine.log, Vec::<String>::new(), "a service was stopped");
            machine.assert_installed(N1, &[N, N1]);
            assert_eq!(machine.alerts.len(), 1);
            // The attempt is spent, whatever the clock says later.
            machine.slow = None;
            machine.now = Some(machine.record().activated);
            only_alerts(&mut machine, "tried already");
        }
    }
}

/// Power fails at every step of a rollback that starts in the last permitted second, and returns after
/// the deadline. Only a rollback that was confirmed in time is finished.
#[test]
fn power_loss_never_starts_a_rollback_after_the_deadline() {
    let ends = [Cell::new(0), Cell::new(0)];
    let points = at_every_point(
        |root| failed(root, WATCHDOG_WINDOW_S),
        |machine| machine.watchdog(true),
        |machine, point| {
            let confirmed = machine.log.iter().any(|step| step == "stop")
                && machine.record().state != State::Held;
            let committed = machine.record().installed.version == N;
            machine.now = machine.now.map(|now| now + 1);
            machine.boot();
            machine.alerts.clear();
            let claimed = machine.record().state != State::Stable;
            machine.resume().unwrap();
            if confirmed {
                machine.assert_installed(N, &[N]);
            } else {
                machine.assert_installed(N1, &[N, N1]);
                assert_eq!(machine.alerts.is_empty(), !claimed, "point {point}");
            }
            assert!(!committed || confirmed, "point {point}");
            let end = &ends[usize::from(confirmed)];
            end.set(end.get() + 1);
            // Whatever happened, nothing goes back a second time.
            let installed = machine.record().installed;
            assert!(machine.watchdog(true).is_err(), "point {point}");
            assert_eq!(machine.record().installed, installed, "point {point}");
        },
    );
    let [undone, finished] = ends.map(Cell::into_inner);
    assert_eq!(undone + finished, points);
    assert!(undone >= 6 && finished >= 6, "{undone} and {finished}");
}

/// Power fails right behind the write of HELD, and then again at every step of the recovery.
#[test]
fn the_recovery_of_an_unconfirmed_rollback_can_be_interrupted_too() {
    let points = at_every_point(
        |root| {
            let mut machine = failed(root, WATCHDOG_WINDOW_S);
            // Two effects each: CLAIMED, the containers that are written down, HELD.
            (machine.effects, machine.crash_at) = (0, Some(5));
            let run = AssertUnwindSafe(|| machine.watchdog(true));
            assert!(catch_unwind(run).is_err());
            let mut machine = Machine::open_at(root);
            assert_eq!(machine.record().state, State::Held);
            machine.no_model = true;
            machine.sick.insert(N1.into());
            machine.boot();
            machine
        },
        Machine::resume,
        |machine, _| {
            machine.boot();
            machine.resume().unwrap();
            machine.assert_installed(N1, &[N, N1]);
        },
    );
    assert!(points > 8, "only {points} points");
}

#[test]
fn everything_that_is_uncertain_only_alerts() {
    let machine = |change: &dyn Fn(&mut Machine), word: &str| {
        let root = tempfile::tempdir().unwrap();
        let mut machine = failed(root.path(), 60);
        change(&mut machine);
        only_alerts(&mut machine, word);
    };
    machine(&|m| m.now = None, "not known");
    machine(&|m| m.now = Some(m.record().activated - 1), "not known");
    machine(&|m| m.sick.clear(), "is healthy");
    machine(&|m| m.no_model = false, "load the model");
    machine(
        &|m| m.guards = Err("ragon-web is not guarded".into()),
        "guarded",
    );

    let root = tempfile::tempdir().unwrap();
    let mut machine = failed(root.path(), 60);
    let update = machine.record().installed.number().unwrap();
    only_alerts_for(&mut machine, update ^ 1, true, "not the one that failed");
    only_alerts_for(&mut machine, update, false, "is off");
}

#[test]
fn an_update_at_an_unknown_time_is_never_undone_automatically() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(root.path());
    machine.no_model = true;
    machine.now = None;
    machine.update(true, N1).unwrap();
    machine.sick.insert(N1.into());
    machine.log.clear();
    // Even if the clock starts at zero.
    machine.now = Some(1);
    only_alerts(&mut machine, "not known");
}

#[test]
fn without_a_previous_version_or_beside_another_update_it_only_alerts() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(root.path());
    machine.no_model = true;
    machine.sick.insert(N.into());
    only_alerts(&mut machine, "no previous version");

    let root = tempfile::tempdir().unwrap();
    let mut machine = failed(root.path(), 60);
    for lock in [
        machine.layout.install_lock.clone(),
        machine.layout.state.join("update.lock"),
    ] {
        let held = fs::File::options().write(true).open(lock).unwrap();
        held.try_lock().unwrap();
        only_alerts(&mut machine, "another update");
        held.unlock().unwrap();
    }
    assert_eq!(machine.watchdog(true), Ok(Outcome::Done));
}

#[test]
fn a_new_update_may_be_undone_again_and_a_person_always_may() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = failed(root.path(), WATCHDOG_WINDOW_S);
    machine.job = Some("a job is running".into());
    assert!(machine.watchdog(true).unwrap_err().contains("a job"));
    machine.job = None;
    machine.assert_installed(N1, &[N, N1]);
    let attempt = machine.record().watchdog.unwrap();
    assert_eq!((attempt.at, attempt.running), (machine.now.unwrap(), false));

    // A person's rollback has no deadline, and one that is interrupted while held starts again.
    machine.now = None;
    (machine.effects, machine.crash_at) = (0, Some(5));
    assert!(catch_unwind(AssertUnwindSafe(|| machine.rollback())).is_err());
    assert_eq!(machine.record().state, State::Held);
    machine.boot();
    assert_eq!(machine.resume(), Ok(Outcome::Done));
    machine.assert_installed(N, &[N]);
    assert_eq!(machine.record().watchdog, None);

    machine.now = Some(5_000_000);
    machine.update(true, N2).unwrap();
    machine.sick.insert(N2.into());
    assert_eq!(machine.watchdog(true), Ok(Outcome::Done));
    assert_eq!(machine.record().installed.version, N);
}

#[test]
fn the_rescue_program_takes_the_request_in_one_form_only() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = failed(root.path(), 60);
    let update = machine.record().installed.number().unwrap();
    let request = format!("--watchdog={update}");
    for wrong in [
        vec![request.as_str()],
        vec!["--rollback", "--watchdog"],
        vec!["--rollback", "--watchdog=x"],
        vec!["--rollback", "--yes", &request],
        vec!["--resume", &request],
    ] {
        assert_eq!(machine.cli(true, &wrong, None).0, 2, "{wrong:?}");
    }
    assert!(machine.log.is_empty());
    let (code, said) = machine.cli(true, &["--rollback", &request], None);
    assert_eq!(
        (code, said.as_str()),
        (0, "Done: the previous version is installed.\n")
    );
    machine.assert_installed(N, &[N]);
}
