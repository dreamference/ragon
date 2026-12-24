//! #198 and R3 in §8 of the spec: the watchdog's rollback before, at and after its deadline.

mod support;

use ragon_update_rollback::{Outcome, State, WATCHDOG_WINDOW_S};
use std::cell::Cell;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use support::{Machine, N, N1, N2, at_every_point};

/// N1 was installed, never started, and `age` seconds have passed.
fn failed(root: &std::path::Path, age: u64) -> Machine {
    failed_ms(root, age * 1000)
}

fn failed_ms(root: &std::path::Path, age: u64) -> Machine {
    let mut machine = Machine::new(root);
    machine.no_model = true;
    assert_eq!(machine.update(true, N1), Ok(Outcome::Done));
    machine.sick.insert(N1.into());
    machine.at_age(age);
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
    // One tick of the clock, and one second.
    for late in [1, 999, 1000] {
        let root = tempfile::tempdir().unwrap();
        let mut machine = failed_ms(root.path(), WATCHDOG_WINDOW_S * 1000 + late);
        only_alerts(&mut machine, "is over");
        machine.assert_installed(N1, &[N, N1]);
    }
}

/// What `--status` tells the watchdog: whole seconds, never too few.
fn age(machine: &mut Machine) -> Option<u64> {
    let (code, status) = machine.cli(true, &["--status"], None);
    assert_eq!(code, 0);
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    status["age"].as_u64()
}

/// R3: 35 minutes after the update the clock on the wall is set back, before the first reading or
/// between the two. Both readings of that clock would show 29 minutes.
#[test]
fn r3_a_wall_clock_that_is_set_back_does_not_reopen_the_window() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = failed(root.path(), 35 * 60);
    machine.now = Some(machine.record().activated + 29 * 60);
    only_alerts(&mut machine, "is over");
    assert_eq!(age(&mut machine), Some(35 * 60));

    for state in [State::Claimed, State::Held] {
        let root = tempfile::tempdir().unwrap();
        let mut machine = failed(root.path(), 29 * 60);
        machine.meanwhile = Some((state, |machine| {
            machine.pass(6 * 60 * 1000);
            machine.now = machine.now.map(|now| now - 6 * 60);
        }));
        assert!(
            machine.watchdog(true).unwrap_err().contains("is over"),
            "{state:?}"
        );
        assert_eq!(machine.log, Vec::<String>::new(), "a service was stopped");
        machine.assert_installed(N1, &[N, N1]);
        assert_eq!(machine.alerts.len(), 1);
    }

    // Set forward or not known, it takes nothing away.
    for now in [Some(9_000_000), Some(0), None] {
        let root = tempfile::tempdir().unwrap();
        let mut machine = failed(root.path(), WATCHDOG_WINDOW_S);
        machine.now = now;
        assert_eq!(machine.watchdog(true), Ok(Outcome::Done), "{now:?}");
    }
}

/// R3: the machine sleeps across the deadline, and its clock on the wall slept too.
#[test]
fn r3_a_suspend_across_the_deadline_counts() {
    for state in [State::Claimed, State::Held] {
        let root = tempfile::tempdir().unwrap();
        let mut machine = failed(root.path(), 60);
        machine.meanwhile = Some((state, |machine| {
            machine.elapsed = machine.elapsed.map(|elapsed| elapsed + 8 * 3600 * 1000);
        }));
        assert!(
            machine.watchdog(true).unwrap_err().contains("is over"),
            "{state:?}"
        );
        assert_eq!(machine.log, Vec::<String>::new(), "a service was stopped");
        machine.assert_installed(N1, &[N, N1]);
        assert_eq!(machine.alerts.len(), 1);
    }
}

/// R3: after a restart nothing says how long the machine was off. The clock of the new boot may even show
/// more than the stored reading. A person can still go back.
#[test]
fn r3_after_a_restart_before_the_claim_it_only_alerts() {
    for since_boot in [0, 40_000, 60_000, 5_000_000] {
        let root = tempfile::tempdir().unwrap();
        let mut machine = failed(root.path(), 60);
        machine.boot();
        machine.elapsed = Some(since_boot);
        machine.log.clear();
        only_alerts(&mut machine, "not known");
        assert_eq!(age(&mut machine), None);
        assert_eq!(machine.record().watchdog, None, "the attempt is not spent");
        assert_eq!(machine.rollback(), Ok(Outcome::Done));
        machine.assert_installed(N, &[N]);
    }
}

/// R3: the time read before a write says nothing about when the write was on the disk.
#[test]
fn a_write_that_ends_after_the_deadline_permits_nothing() {
    for state in [State::Claimed, State::Held] {
        for (age, in_time) in [(WATCHDOG_WINDOW_S - 1, true), (WATCHDOG_WINDOW_S, false)] {
            let root = tempfile::tempdir().unwrap();
            let mut machine = failed(root.path(), age);
            machine.meanwhile = Some((state, |machine| machine.pass(1000)));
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
            machine.meanwhile = None;
            machine.at_age(0);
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
            machine.pass(1000);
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
            let why = machine.watchdog(true).unwrap_err();
            let reason = match (confirmed, claimed || machine.record().watchdog.is_some()) {
                (true, _) => "no previous version",
                (false, true) => "tried already",
                (false, false) => "not known",
            };
            assert!(why.contains(reason), "point {point}: {why}");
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
            // The two effects of CLAIMED and the two of the file beside it, the two of the containers that
            // are written down, then those of HELD.
            (machine.effects, machine.crash_at) = (0, Some(9));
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
    machine(&|m| m.elapsed = None, "not known");
    let before = |m: &mut Machine| m.elapsed = Some(m.record().since.unwrap().ms - 1);
    machine(&before, "not known");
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
    machine.elapsed = None;
    machine.update(true, N1).unwrap();
    machine.sick.insert(N1.into());
    machine.log.clear();
    assert_eq!(machine.record().since, None);
    // Even if the clock can be read later.
    machine.elapsed = Some(1);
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
    assert_eq!(
        (attempt.at, attempt.running),
        (machine.elapsed.unwrap(), false)
    );

    // A person's rollback has no deadline, and one that is interrupted while held starts again.
    machine.elapsed = None;
    (machine.effects, machine.crash_at) = (0, Some(9));
    assert!(catch_unwind(AssertUnwindSafe(|| machine.rollback())).is_err());
    assert_eq!(machine.record().state, State::Held);
    machine.boot();
    assert_eq!(machine.resume(), Ok(Outcome::Done));
    machine.assert_installed(N, &[N]);
    assert_eq!(machine.record().watchdog, None);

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
