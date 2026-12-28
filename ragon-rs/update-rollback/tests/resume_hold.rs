//! An interrupted rollback starts once more. By then it may have stopped the services and replaced the
//! files outside the versions, so a hold that is refused now must not leave the machine as it is.

mod support;

use ragon_update_rollback::{Outcome, State};
use support::{Machine, N, N1, at_every_point};

#[test]
fn a_resumed_rollback_whose_hold_is_refused_brings_the_installed_version_back() {
    let tried = std::cell::Cell::new(0);
    let updated = |root: &std::path::Path| {
        let mut machine = Machine::new(root);
        assert_eq!(machine.update(true, N1), Ok(Outcome::Done));
        machine
    };
    at_every_point(updated, Machine::rollback, |machine, point| {
        if !matches!(machine.record().state, State::Held | State::Checking) {
            return;
        }
        tried.set(tried.get() + 1);
        machine.job = Some("a Night Shift job is running".into());
        let told = machine.resume();
        // Its programs, its files outside the versions, and its services: all of one version.
        machine.assert_installed(N1, &[N, N1]);
        assert!(
            matches!(&told, Ok(Outcome::Returned(why)) if why.contains("Night Shift")),
            "point {point}: {told:?}"
        );
        // Nothing is left over that stops the next one.
        machine.job = None;
        assert_eq!(machine.rollback(), Ok(Outcome::Done), "point {point}");
        machine.assert_installed(N, &[N]);
    });
    assert!(tried.get() > 5, "only {} points", tried.get());
}
