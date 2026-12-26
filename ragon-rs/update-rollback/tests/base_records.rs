//! Tracker #1860: the records of the version before the first new fields (tracker #217). The files in
//! `records-217/` are what the engine of commit 2a54f9fe08 wrote at every step of a set-up, an update, a
//! rollback, a rollback for the watchdog and an undo, on the machine of `support`. Nothing in them is
//! changed here but the hashes of the versions and the name of the boot, which belong to one machine.

mod earlier;
mod support;

use ragon_update_rollback::{Entry, Outcome, Record, State, WATCHDOG_WINDOW_S, entry};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use support::{Machine, N, N1, N2, at_every_point};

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
                earlier::reads(machine, &at);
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

/// Tracker #1860 and #4222: of a field that is there twice nobody knows which one was meant. A record of the
/// earlier version is read through the same function.
#[test]
fn a_record_that_says_a_field_twice_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(root.path());
    machine.update(true, N1).unwrap();
    let path = machine.layout.record();
    let own = fs::read_to_string(&path).unwrap();
    assert_eq!(mapped(&machine), "stable-previous");
    let earlier = fs::read_to_string(&path).unwrap();
    let value: serde_json::Value = serde_json::from_str(&earlier).unwrap();
    let nested = |part: &str, field: &str| {
        let said = format!("\"{field}\": {}", value[part][field]);
        (said.clone(), format!("{said}, {said}"))
    };
    for text in [&own, &earlier] {
        fs::write(&path, text).unwrap();
        assert_eq!(machine.record().state, State::Stable);
        for (said, twice) in [
            (
                "\"state\": \"stable\"".into(),
                "\"state\": \"repair\", \"state\": \"stable\"".into(),
            ),
            (
                "\"boot\": null".into(),
                "\"boot\": null, \"boot\": null".into(),
            ),
            (
                "\"format\":".into(),
                "\"prepared\": true, \"prepared\": false, \"format\":".into(),
            ),
            nested("installed", "id"),
            nested("previous", "manifest"),
        ] {
            assert!(text.contains(&said), "{said} is not in {text}");
            fs::write(&path, text.replacen(&said, &twice, 1)).unwrap();
            let why = Record::read(&machine.layout).unwrap_err();
            assert!(
                why.contains("cannot be read: duplicate field"),
                "{twice}: {why}"
            );
            assert!(entry(&machine.layout).is_err(), "{twice}");
        }
    }
}

/// `prepare` on a machine that the earlier version set up: the record is that version's, and so are the
/// programs at the old paths, which stay for good.
fn set_up_earlier(root: &Path) -> Machine {
    let machine = Machine::new(root);
    assert_eq!(mapped(&machine), "stable");
    let _ = fs::remove_file(machine.layout.state.join("record-more.json"));
    earlier::reads(&machine, "set up");
    machine
}

/// Restarts and finishes, and the earlier reader follows every step.
fn finish(machine: &mut Machine, at: &str) {
    for _ in 0..3 {
        machine.restart();
        let resumed = machine.resume();
        assert!(machine.running.is_some() && machine.open, "{at}");
        assert!(
            resumed.is_ok() || !machine.layout.record().exists(),
            "{at}: {resumed:?}"
        );
        earlier::reads(machine, at);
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
}

/// Tracker #1867: this version works on a machine that the earlier one set up. There the reader of the
/// earlier one goes on asking the record which version to start: at the old paths for good, and as
/// `ragon-rescue` until an update has replaced that. The power fails at every step, and it reads every record,
/// with the same answer as the reader of this version.
#[test]
fn the_earlier_reader_follows_every_step_after_the_first_update() {
    type Step = (
        fn(&Path) -> Machine,
        fn(&mut Machine) -> Result<Outcome, String>,
    );
    let updated = |root: &Path| {
        let mut machine = set_up_earlier(root);
        machine.no_model = true;
        machine.update(true, N1).unwrap();
        machine
    };
    let failed = |root: &Path| {
        let mut machine = set_up_earlier(root);
        machine.no_model = true;
        machine.update(true, N1).unwrap();
        machine.sick.insert(N1.into());
        machine
    };
    let steps: [Step; 6] = [
        (set_up_earlier, |machine| machine.update(true, N1)),
        (set_up_earlier, |machine| {
            machine.sick.insert(N1.into());
            machine.update(true, N1)
        }),
        (updated, |machine| machine.rollback()),
        // Only the time of the update allows it, so that is not lost.
        (failed, |machine| {
            let done = machine.watchdog(true);
            assert!(done.is_ok(), "{done:?}");
            done
        }),
        (updated, |machine| {
            assert!(machine.record().since.is_some());
            machine.update(true, N2)
        }),
        (updated, |machine| {
            let (code, out) = machine.cli(true, &["--undo", "--yes"], None);
            assert_eq!(code, 0, "{out}");
            Ok(Outcome::Nothing)
        }),
    ];
    for (step, (prepare, action)) in steps.into_iter().enumerate() {
        let action = |machine: &mut Machine| {
            let done = action(machine);
            earlier::reads(machine, &format!("step {step}, done"));
            done
        };
        let points = at_every_point(prepare, action, |machine, point| {
            let at = format!("step {step}, point {point}");
            earlier::reads(machine, &at);
            // Whichever of the two files was written last, the record has its own time.
            if step == 4 && machine.layout.record().exists() {
                assert!(machine.record().since.is_some(), "{at}");
            }
            finish(machine, &at);
        });
        assert!(points > 5, "step {step}");
    }
}

/// Tracker #1867: the earlier version begins the first update, or a rollback, and the power fails. This
/// version finishes it, and the power fails at every step of that too.
#[test]
fn an_operation_that_the_earlier_version_began_is_finished_for_its_reader() {
    type Step = (
        fn(&Path) -> Machine,
        fn(&mut Machine) -> Result<Outcome, String>,
    );
    let steps: [Step; 3] = [
        (Machine::new, |machine| machine.update(true, N1)),
        (Machine::new, |machine| {
            machine.sick.insert(N1.into());
            machine.update(true, N1)
        }),
        (
            |root| {
                let mut machine = Machine::new(root);
                machine.no_model = true;
                machine.update(true, N1).unwrap();
                machine
            },
            |machine| machine.rollback(),
        ),
    ];
    let mut seen = BTreeSet::new();
    for (prepare, action) in steps {
        // The first point with each record of the earlier version.
        let found = RefCell::new(BTreeMap::new());
        at_every_point(prepare, action, |machine, point| {
            let name = mapped(machine);
            found.borrow_mut().entry(name).or_insert(point);
        });
        for (name, first) in found.into_inner() {
            let interrupted = |root: &Path| {
                use std::panic::{AssertUnwindSafe, catch_unwind};
                let mut machine = prepare(root);
                (machine.effects, machine.crash_at) = (0, Some(first));
                assert!(catch_unwind(AssertUnwindSafe(|| action(&mut machine))).is_err());
                assert_eq!(mapped(&machine), name);
                let _ = fs::remove_file(machine.layout.state.join("record-more.json"));
                earlier::reads(&machine, &name);
                machine.restart();
                machine
            };
            let resume = |machine: &mut Machine| {
                let done = machine.resume();
                earlier::reads(machine, &name);
                done
            };
            at_every_point(interrupted, resume, |machine, point| {
                let at = format!("{name}, point {point}");
                earlier::reads(machine, &at);
                finish(machine, &at);
            });
            seen.insert(name);
        }
    }
    for name in [
        "claimed-update",
        "held-update",
        "held-update-returning",
        "checking-update",
        "held-rollback",
    ] {
        assert!(seen.contains(name), "{name} is not in {seen:?}");
    }
}

/// A set-up of the earlier version that only waits for its restart. Meanwhile an older updater replaced
/// `files` of the installed programs, so the set-up fails.
fn failed_earlier(root: &Path, files: usize) -> Machine {
    let mut machine = Machine::before_set_up(root);
    assert_eq!(machine.adopt(true), Ok(Outcome::Restart));
    assert_eq!(mapped(&machine), "adopting-boot");
    let _ = fs::remove_file(machine.layout.state.join("record-more.json"));
    earlier::reads(&machine, "set up");
    machine.closed = false;
    machine.old_updater(N1, files).unwrap();
    machine.closed = true;
    machine.restart();
    machine
}

/// Tracker #1867: this version takes such a set-up back, or keeps its copy. The programs at the old paths
/// are the earlier version's and ask the record at every start, so they have to read each step of that too,
/// wherever the power fails.
#[test]
fn a_set_up_of_the_earlier_version_that_fails_never_stops_its_reader() {
    let seen = RefCell::new(BTreeSet::new());
    for files in [1, usize::MAX] {
        let prepare = |root: &Path| failed_earlier(root, files);
        let resume = |machine: &mut Machine| {
            let done = machine.resume();
            earlier::reads(machine, &format!("{files} files, done"));
            done
        };
        let points = at_every_point(prepare, resume, |machine, point| {
            for again in 0..3 {
                let at = format!("{files} files, point {point}, start {again}");
                earlier::reads(machine, &at);
                if machine.layout.record().exists() {
                    let state = format!("{:?}", machine.record().state);
                    seen.borrow_mut().insert(state);
                }
                assert!(
                    machine.whole_generation(N).is_some() || machine.whole_old().is_some(),
                    "{at}"
                );
                machine.restart();
                let _ = machine.resume();
                assert!(machine.running.is_some() && machine.open, "{at}");
            }
        });
        assert!(points > 3, "{files} files: {points}");
    }
    let seen = seen.into_inner();
    for state in ["Kept", "Fallback", "Leaving"] {
        assert!(seen.contains(state), "{state} is not in {seen:?}");
    }
}

/// The record says by itself that the set-up failed. Without the file beside it the rest is unknown, and
/// then nothing is taken for an answer of the installed version, so the only whole copy stays.
#[test]
fn a_failed_set_up_is_known_by_its_record_alone() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = failed_earlier(root.path(), 1);
    let more = machine.layout.state.join("record-more.json");
    for start in 0..3 {
        assert!(matches!(machine.resume(), Ok(Outcome::Kept(_))), "{start}");
        fs::remove_file(&more).unwrap();
        earlier::reads(&machine, "without the file");
        let record = machine.record();
        assert_eq!(record.state, State::Fallback, "{start}");
        assert!(record.boot.is_some() && record.tried.is_some(), "{start}");
        assert_eq!(machine.whole_generation(N).as_deref(), Some(N), "{start}");
        machine.restart();
        assert_eq!(machine.running.as_deref(), Some(N), "{start}");
    }
}

/// What came after the earlier version is beside the record and belongs to exactly one. The earlier program
/// replaces the record alone: then its fields are unknown, and nothing is taken from the one before.
#[test]
fn the_fields_beside_the_record_belong_to_that_record() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(root.path());
    machine.update(true, N1).unwrap();
    let more = machine.layout.state.join("record-more.json");
    let beside = fs::read_to_string(&more).unwrap();
    assert!(machine.record().since.is_some());
    // An administrator set the time that people see, or the earlier program wrote.
    let path = machine.layout.record();
    let own = fs::read_to_string(&path).unwrap();
    let mut value: serde_json::Value = serde_json::from_str(&own).unwrap();
    value["activated"] = 1.into();
    fs::write(&path, value.to_string()).unwrap();
    assert_eq!(machine.record().since, None);
    fs::write(&path, &own).unwrap();
    assert!(machine.record().since.is_some());
    // Without the file they are unknown too.
    fs::remove_file(&more).unwrap();
    assert_eq!(machine.record().since, None);
    // Damaged, doubled, or two answers for one record: refused, as the record itself is.
    let entries: Vec<serde_json::Value> = serde_json::from_str(&beside).unwrap();
    let of = format!("\"of\": {}", entries[0]["of"]);
    assert!(beside.contains(&of), "{beside}");
    for bad in [
        beside[..beside.len() / 2].to_string(),
        beside.replacen(&of, &format!("{of}, {of}"), 1),
        serde_json::json!([entries[0], entries[0]]).to_string(),
    ] {
        fs::write(&more, &bad).unwrap();
        let why = Record::read(&machine.layout).unwrap_err();
        assert!(why.contains("record-more.json"), "{why}");
        assert!(entry(&machine.layout).is_err(), "{bad}");
    }
    fs::write(&more, &beside).unwrap();
    // A later version may say more there.
    fs::write(
        &more,
        beside.replacen(&of, &format!("{of}, \"later\": 1"), 1),
    )
    .unwrap();
    assert!(machine.record().since.is_some());
}
