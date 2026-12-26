//! The owners of what the folder drills make (`owned/mod.rs`), with things that are drawn: a name that is
//! taken, a step that fails half-way, a removal that fails, and a drill that stops in the middle.

mod owned;

use owned::{Away, Owned, may};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

/// A machine: what is on it, and what does not go away.
#[derive(Clone, Default)]
struct Machine {
    there: Rc<RefCell<BTreeSet<&'static str>>>,
    stuck: Rc<RefCell<BTreeSet<&'static str>>>,
    taken: Rc<RefCell<Vec<&'static str>>>,
}

impl Machine {
    fn has(&self, name: &'static str) -> impl Fn() -> Result<bool, String> + 'static {
        let there = self.there.clone();
        move || Ok(there.borrow().contains(name))
    }

    fn away(&self, name: &'static str) -> impl Fn() -> Result<Away, String> + 'static {
        let machine = self.clone();
        move || {
            machine.taken.borrow_mut().push(name);
            if machine.stuck.borrow().contains(name) {
                return Err("in use".into());
            }
            machine.there.borrow_mut().remove(name);
            Ok(Away::Gone)
        }
    }

    fn makes(&self, owned: &Owned, name: &'static str) -> Result<(), String> {
        let there = self.there.clone();
        let make = move || {
            there.borrow_mut().insert(name);
            Ok(())
        };
        owned.make(name, self.has(name), make, self.away(name))
    }

    fn all(&self) -> Vec<&'static str> {
        self.there.borrow().iter().copied().collect()
    }
}

#[test]
fn a_thing_that_is_there_already_is_refused_and_never_taken_away() {
    let machine = Machine::default();
    machine.there.borrow_mut().insert("folder");
    let owned = Owned::default();
    assert!(
        machine
            .makes(&owned, "folder")
            .unwrap_err()
            .contains("is there already")
    );
    let expected = owned.expect("folder", machine.has("folder"), machine.away("folder"));
    assert!(expected.unwrap_err().contains("is there already"));
    machine.makes(&owned, "account").unwrap();
    assert!(owned.end().is_empty());
    assert_eq!(*machine.taken.borrow(), ["account"]);
    assert_eq!(machine.all(), ["folder"]);
}

#[test]
fn what_cannot_be_looked_for_is_refused_before_it_is_made() {
    let machine = Machine::default();
    let owned = Owned::default();
    let unknown = || Err("access denied".to_string());
    let made = owned.make(
        "rule",
        unknown,
        || -> Result<(), String> { panic!("made") },
        machine.away("rule"),
    );
    assert!(made.unwrap_err().contains("not known: access denied"));
    assert!(owned.end().is_empty());
}

#[test]
fn a_drill_that_stops_in_the_middle_takes_away_what_it_made_so_far_and_nothing_else() {
    let machine = Machine::default();
    machine.there.borrow_mut().insert("somebody's");
    let seen = machine.clone();
    let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let owned = Owned::default();
        machine.makes(&owned, "account").unwrap();
        owned
            .expect("service", machine.has("service"), machine.away("service"))
            .unwrap();
        panic!("the group is not there");
    }));
    assert!(stopped.is_err());
    // The service never came to be: nobody is asked to take it away.
    assert_eq!(*seen.taken.borrow(), ["account"]);
    assert_eq!(seen.all(), ["somebody's"]);
}

#[test]
fn a_removal_that_fails_is_told_and_stops_no_other() {
    let machine = Machine::default();
    machine.stuck.borrow_mut().insert("task");
    let owned = Owned::default();
    for name in ["account", "task", "folder"] {
        machine.makes(&owned, name).unwrap();
    }
    assert_eq!(owned.end(), ["task"]);
    assert_eq!(*machine.taken.borrow(), ["folder", "task", "account"]);
    assert_eq!(machine.all(), ["task"]);
    // Told once more when it is asked again, and never as gone.
    assert_eq!(owned.end(), ["task"]);
}

#[test]
fn a_removal_that_only_says_it_worked_is_no_removal() {
    let machine = Machine::default();
    let owned = Owned::default();
    machine.there.borrow_mut().insert("before");
    let there = machine.there.clone();
    let make = move || {
        there.borrow_mut().insert("task");
        Ok(())
    };
    owned
        .make("task", machine.has("task"), make, || Ok(Away::Gone))
        .unwrap();
    assert_eq!(owned.end(), ["task"]);
}

#[test]
fn a_drill_that_ends_well_but_leaves_something_fails() {
    let machine = Machine::default();
    machine.stuck.borrow_mut().insert("task");
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let owned = Owned::default();
        machine.makes(&owned, "task").unwrap();
    }));
    let why = *ended.unwrap_err().downcast::<String>().unwrap();
    assert!(why.contains("left behind") && why.contains("task"), "{why}");
}

#[test]
fn what_a_failed_step_left_is_told_and_not_touched() {
    let machine = Machine::default();
    let owned = Owned::default();
    let there = machine.there.clone();
    let make = move || -> Result<(), String> {
        there.borrow_mut().insert("account");
        Err("no answer".into())
    };
    let made = owned.make(
        "account",
        machine.has("account"),
        make,
        machine.away("account"),
    );
    assert!(made.unwrap_err().contains("no answer"));
    assert_eq!(owned.end(), ["account"]);
    assert!(machine.taken.borrow().is_empty());
}

#[test]
fn what_windows_holds_until_a_restart_is_neither_gone_nor_left() {
    let machine = Machine::default();
    let owned = Owned::default();
    let later = || Ok(Away::AfterRestart("remove it".into()));
    owned
        .expect("profile", machine.has("profile"), later)
        .unwrap();
    machine.there.borrow_mut().insert("profile");
    assert!(owned.end().is_empty());
}

#[test]
fn one_thing_can_go_before_the_others() {
    let machine = Machine::default();
    let owned = Owned::default();
    machine.makes(&owned, "account").unwrap();
    machine.makes(&owned, "task").unwrap();
    owned.give_up("task");
    assert_eq!(machine.all(), ["account"]);
    assert!(owned.end().is_empty());
}

#[test]
fn only_a_denial_says_that_somebody_may_not() {
    use std::io::Error;
    assert_eq!(may(Ok(())), Ok(true));
    assert_eq!(
        may::<()>(Err(Error::from_raw_os_error(owned::ACCESS_DENIED))),
        Ok(false)
    );
    // Not there, open elsewhere, no space, a name that is taken: as Windows numbers them.
    for other in [2, 32, 112, 183] {
        let said = may::<()>(Err(Error::from_raw_os_error(other)));
        assert!(said.unwrap_err().contains("says nothing"), "{other}");
    }
}
