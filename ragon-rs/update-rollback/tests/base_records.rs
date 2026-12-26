//! Tracker #1860: the records of the version before the first new fields (tracker #217). The files in
//! `records-217/` are what the engine of commit 2a54f9fe08 wrote at every step of a set-up, an update, a
//! rollback, a rollback for the watchdog and an undo, on the machine of `support`. Nothing in them is
//! changed here but the hashes of the versions and the name of the boot, which belong to one machine.

mod support;

use ragon_update_rollback::{Entry, Outcome, Record, State, WATCHDOG_WINDOW_S, entry};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use support::{Machine, N, N1, at_every_point};

macro_rules! records {
    ($($name:literal),* $(,)?) => {
        [$(($name, include_str!(concat!("records-217/", $name, ".json")))),*]
    };
}

const RECORDS: [(&str, &str); 17] = records!(
    "adopting",
    "adopting-boot",
    "adopting-unsealed",
    "checking-rollback",
    "checking-rollback-watchdog-running",
    "checking-update",
    "claimed-rollback",
    "claimed-rollback-watchdog-running",
    "claimed-update",
    "held-rollback",
    "held-rollback-watchdog-running",
    "held-update",
    "held-update-returning",
    "leaving",
    "stable",
    "stable-previous",
    "stable-watchdog-previous",
);

/// The name of the file with a record like this one. That version wrote the boot into an unfinished set-up
/// last, so there it says that only the restart is missing.
fn name_of(record: &Record) -> String {
    let mut name = format!("{:?}", record.state).to_lowercase();
    if record.state == State::Adopting && record.prepared {
        name += "-boot";
    }
    if let Some(operation) = record.operation {
        name += &format!("-{operation:?}").to_lowercase();
    }
    if let Some(attempt) = record.watchdog {
        name += "-watchdog";
        name += if attempt.running { "-running" } else { "" };
    }
    if record.state == State::Stable && record.previous.is_some() {
        name += "-previous";
    }
    if record.returning {
        name += "-returning";
    }
    if record.installed.manifest.is_empty() {
        name += "-unsealed";
    }
    name
}

/// Put the record that the earlier version would have written here in place of this one's.
fn replace(machine: &Machine) -> Option<String> {
    let own = machine.record();
    let name = name_of(&own);
    let (_, text) = RECORDS.iter().find(|(known, _)| **known == name)?;
    let mut text = (*text).to_string();
    let old: serde_json::Value = serde_json::from_str(&text).unwrap();
    let versions = [
        Some(&own.installed),
        own.previous.as_ref(),
        own.target.as_ref(),
    ];
    for version in versions.into_iter().flatten() {
        for part in ["installed", "previous", "target"] {
            if old[part]["id"] == *version.id && old[part]["manifest"] != "" {
                let hash = old[part]["manifest"].as_str().unwrap();
                text = text.replace(hash, &version.manifest);
            }
        }
    }
    if let (Some(then), Some(now)) = (old["boot"].as_str(), &own.boot) {
        text = text.replace(
            &format!("\"boot\": \"{then}\""),
            &format!("\"boot\": \"{now}\""),
        );
    }
    fs::write(machine.layout.record(), text).unwrap();
    Some(name)
}

fn mapped(machine: &Machine) -> String {
    replace(machine).expect("a record like this one")
}

/// The files are those of the earlier version: none has a field that came later.
#[test]
fn the_fixtures_have_no_field_of_a_later_version() {
    let shapes: BTreeSet<Vec<String>> = RECORDS
        .iter()
        .map(|(_, text)| {
            let record: BTreeMap<String, serde_json::Value> = serde_json::from_str(text).unwrap();
            record.into_keys().collect()
        })
        .collect();
    assert_eq!(shapes.len(), 1);
    for later in ["since", "copy", "prepared", "tried"] {
        assert!(
            !shapes.first().unwrap().contains(&later.to_string()),
            "{later}"
        );
    }
}

#[test]
fn an_installation_of_the_earlier_version_starts_resumes_and_updates() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(root.path());
    assert_eq!(mapped(&machine), "stable");
    machine.restart();
    let kept = machine.layout.generation(N);
    assert_eq!(entry(&machine.layout), Ok(Entry::Generation(kept)));
    assert_eq!(machine.running.as_deref(), Some(N));
    assert_eq!(machine.resume(), Ok(Outcome::Nothing));
    assert_eq!(machine.update(true, N1), Ok(Outcome::Done));
    assert_eq!(mapped(&machine), "stable-previous");
    assert_eq!(machine.rollback(), Ok(Outcome::Done));
    machine.assert_installed(N, &[N]);
}

/// Only the restart was missing: in the same boot it still is, and in the next one the set-up is finished.
#[test]
fn a_set_up_of_the_earlier_version_is_finished_after_the_restart() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = Machine::before_set_up(root.path());
    assert_eq!(machine.adopt(true), Ok(Outcome::Restart));
    assert_eq!(mapped(&machine), "adopting-boot");
    assert_eq!(entry(&machine.layout), Ok(Entry::Old));
    assert_eq!(machine.resume(), Ok(Outcome::Restart));
    machine.restart();
    assert_eq!(machine.running.as_deref(), Some(N));
    assert_eq!(machine.resume(), Ok(Outcome::Adopted));
    machine.assert_installed(N, &[N]);
}

/// Its time is a clock that can be set, and says nothing about the one that counts now.
#[test]
fn an_attempt_of_the_earlier_watchdog_is_spent() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(root.path());
    machine.no_model = true;
    machine.update(true, N1).unwrap();
    machine.sick.insert(N1.into());
    machine.meanwhile = Some((State::Held, |machine| {
        machine.pass(WATCHDOG_WINDOW_S * 1000 + 1);
    }));
    machine.watchdog(true).unwrap_err();
    assert_eq!(mapped(&machine), "stable-watchdog-previous");
    machine.restart();
    assert_eq!(machine.resume(), Ok(Outcome::Nothing));
    assert!(
        machine
            .watchdog(true)
            .unwrap_err()
            .contains("tried already")
    );
    machine.assert_installed(N1, &[N, N1]);
}

/// The power fails at every step, and the record is one of the earlier version. The same programs start as
/// with this version's own record, and after at most two more restarts one whole version is installed.
#[test]
fn every_unfinished_step_of_the_earlier_version_is_finished() {
    type Step = (
        fn(&Path) -> Machine,
        fn(&mut Machine) -> Result<Outcome, String>,
    );
    let updated = |root: &Path| {
        let mut machine = Machine::new(root);
        machine.no_model = true;
        machine.update(true, N1).unwrap();
        machine
    };
    let failed = |root: &Path| {
        let mut machine = Machine::new(root);
        machine.no_model = true;
        machine.update(true, N1).unwrap();
        machine.sick.insert(N1.into());
        machine
    };
    let steps: [Step; 6] = [
        (Machine::before_set_up, |machine| machine.adopt(true)),
        (Machine::new, |machine| machine.update(true, N1)),
        (Machine::new, |machine| {
            machine.sick.insert(N1.into());
            machine.update(true, N1)
        }),
        (updated, |machine| machine.rollback()),
        (failed, |machine| machine.watchdog(true)),
        (updated, |machine| {
            let (code, out) = machine.cli(true, &["--undo", "--yes"], None);
            assert_eq!(code, 0, "{out}");
            Ok(Outcome::Nothing)
        }),
    ];
    let seen = RefCell::new(BTreeSet::new());
    for (prepare, action) in steps {
        at_every_point(prepare, action, |machine, point| {
            if !machine.layout.record().exists() {
                return;
            }
            let starts = entry(&machine.layout);
            let Some(name) = replace(machine) else {
                return;
            };
            let at = format!("{name}, point {point}");
            assert_eq!(entry(&machine.layout), starts, "{at}");
            for _ in 0..3 {
                machine.restart();
                match machine.resume() {
                    Err(why) if machine.layout.record().exists() => panic!("{at}: {why}"),
                    _ => {}
                }
                assert!(machine.running.is_some() && machine.open, "{at}");
            }
            if machine.layout.record().exists() {
                assert_eq!(machine.record().state, State::Stable, "{at}");
                let installed = machine.record().installed.version;
                assert_eq!(
                    machine.whole_generation(&installed),
                    Some(installed),
                    "{at}"
                );
            } else {
                assert!(machine.whole_old().is_some(), "{at}");
                assert!(!machine.guarded && !machine.closed, "{at}");
            }
            seen.borrow_mut().insert(name);
        });
    }
    let seen = seen.into_inner();
    let missing: Vec<_> = RECORDS
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| !seen.contains(*name))
        // The tests above have them.
        .filter(|name| !["adopting-boot", "stable-watchdog-previous"].contains(name))
        .collect();
    assert!(missing.is_empty(), "not reached: {missing:?}");
}
