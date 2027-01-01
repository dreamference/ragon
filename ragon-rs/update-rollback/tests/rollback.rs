//! The cases for one node of specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md §10, on a test install.

mod support;

use ragon_update_rollback::{Engine, Launch, Outcome, State, entry};
use std::collections::BTreeMap;
use std::env::consts::EXE_SUFFIX;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::Command;
use support::{Machine, N, N1, N2, at_every_point};

fn updated(root: &std::path::Path) -> Machine {
    let mut machine = Machine::new(root);
    assert_eq!(machine.update(true, N1).unwrap(), Outcome::Done);
    machine
}

/// `action` refuses with every one of `words`, and the machine is as it was.
fn refuses(
    machine: &mut Machine,
    words: &[&str],
    action: impl FnOnce(&mut Machine) -> Result<Outcome, String>,
) {
    let (before, running) = (machine.files(), machine.running.clone());
    let why = action(machine).unwrap_err();
    for word in words {
        assert!(why.contains(word), "{why:?} does not name {word:?}");
    }
    assert_eq!(machine.files(), before);
    assert_eq!((machine.running.clone(), machine.open), (running, true));
}

#[test]
fn b1_update_then_roll_back() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(root.path());
    let before = machine.files();
    assert_eq!(machine.update(true, N1).unwrap(), Outcome::Done);
    machine.assert_installed(N1, &[N, N1]);
    assert_eq!(machine.record().previous.unwrap().version, N);

    assert_eq!(machine.rollback().unwrap(), Outcome::Done);
    machine.assert_installed(N, &[N]);
    // Everything but the record is byte for byte what it was, the launch record included.
    let (mut after, mut before) = (machine.files(), before);
    for record in [machine.layout.record(), machine.layout.record_more()] {
        after.remove(&record);
        before.remove(&record);
    }
    assert_eq!(after, before);
    machine.boot();
    machine.assert_installed(N, &[N]);
}

#[test]
fn b1_only_one_version_back_is_kept() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    machine.update(true, N2).unwrap();
    machine.assert_installed(N2, &[N1, N2]);
    machine.rollback().unwrap();
    machine.assert_installed(N1, &[N1]);
}

#[test]
fn a_failed_stop_recovers_at_the_next_boot_without_entering_repair() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(root.path());
    machine.stop_error = Some("service did not stop".into());
    let error = machine.update(true, N1).unwrap_err();
    assert!(error.contains("service did not stop"), "{error}");
    let record = machine.record();
    assert_eq!(record.state, State::Held);
    assert!(record.returning);
    assert!(!machine.open);
    assert_eq!(machine.running.as_deref(), Some(N));

    machine.stop_error = None;
    machine.boot();
    machine.resume().unwrap();
    machine.assert_installed(N, &[N]);
}

/// A store that no version lists, because it has no format to compare.
#[test]
fn b6_a_store_no_version_lists_stops_the_way_back_and_no_update() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(root.path());
    let stores = machine.stores.as_mut().unwrap();
    stores.insert("accounts".into(), vec!["without a number".into()]);
    assert_eq!(machine.update(true, N1).unwrap(), Outcome::Done);
    machine.assert_installed(N1, &[N, N1]);
    machine.log.clear();
    let words = ["does not know the store accounts"];
    refuses(&mut machine, &words, Machine::rollback);
    assert!(machine.log.is_empty(), "{:?}", machine.log);
}

#[test]
fn b2_a_full_volume_stops_the_update_before_any_file_changes() {
    for volume in ["generations", "state", ""] {
        let root = tempfile::tempdir().unwrap();
        let mut machine = Machine::new(root.path());
        let path = root.path().join(volume);
        // Room for the preallocated part alone is not enough.
        machine
            .free
            .insert(path.clone(), machine.layout.reserve_bytes);
        refuses(
            &mut machine,
            &[
                "Not enough room",
                path.to_str().unwrap(),
                "2 MB needed",
                "1 MB free",
            ],
            |machine| machine.update(true, N1),
        );
        machine.free.clear();
        assert_eq!(machine.update(true, N1).unwrap(), Outcome::Done);
    }
}

#[test]
fn b2_a_rollback_needs_room_only_for_the_copies() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    machine.free.insert(machine.layout.generations.clone(), 0);
    machine.free.insert(machine.layout.state.clone(), 1000);
    refuses(&mut machine, &["Not enough room"], Machine::rollback);
    machine.free.remove(&machine.layout.state.clone());
    assert_eq!(machine.rollback().unwrap(), Outcome::Done);
}

#[test]
fn b3_switch_off_refuses_and_keeps_nothing() {
    // Never on: no record, so nothing is kept and nothing is created.
    let root = tempfile::tempdir().unwrap();
    let mut bare = Machine::open_at(root.path());
    for (enabled, words) in [(false, "rollback is off"), (true, "not set up")] {
        let (code, out) = bare.cli(enabled, &["--rollback", "--yes"], None);
        assert_eq!((code, out.lines().count()), (1, 1), "{out}");
        assert!(out.contains(words), "{out}");
    }
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);

    // On, then off: refused, and the next update commits through the record without a kept version.
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    let before = machine.files();
    let (code, out) = machine.cli(false, &["--rollback", "--yes"], None);
    assert_eq!(code, 1);
    assert!(out.contains("rollback is off"), "{out}");
    assert_eq!(machine.files(), before);
    assert_eq!(machine.update(false, N2).unwrap(), Outcome::Done);
    machine.assert_installed(N2, &[N2]);
    assert_eq!(machine.record().previous, None);
}

/// What may run right after power returns, before any recovery.
fn assert_entries_obey(machine: &mut Machine) {
    let record = machine.record();
    machine.boot();
    match record.state {
        State::Stable | State::Claimed => {
            assert_eq!(machine.running, Some(record.installed.version))
        }
        _ => assert_eq!(machine.running, None),
    }
}

#[test]
fn b4_an_update_that_loses_power_anywhere_ends_whole() {
    let points = at_every_point(
        Machine::new,
        |machine| machine.update(true, N1),
        |machine, point| {
            assert_entries_obey(machine);
            let committed = machine.record().installed.version == N1;
            machine
                .resume()
                .unwrap_or_else(|why| panic!("point {point}: {why}"));
            if committed {
                machine.assert_installed(N1, &[N, N1]);
            } else {
                machine.assert_installed(N, &[N]);
                assert_eq!(machine.update(true, N1).unwrap(), Outcome::Done);
            }
        },
    );
    assert!(points > 15, "only {points} points");
}

#[test]
fn b4_a_rollback_that_loses_power_anywhere_ends_whole() {
    let points = at_every_point(updated, Machine::rollback, |machine, point| {
        assert_entries_obey(machine);
        let begun = machine.record();
        machine
            .resume()
            .unwrap_or_else(|why| panic!("point {point}: {why}"));
        // Before the hold it is dropped; from the hold on it starts again.
        if begun.state == State::Claimed
            || (begun.state == State::Stable && begun.installed.version == N1)
        {
            machine.assert_installed(N1, &[N, N1]);
            assert_eq!(machine.rollback().unwrap(), Outcome::Done);
        }
        machine.assert_installed(N, &[N]);
    });
    assert!(points > 15, "only {points} points");
}

#[test]
fn b4_a_recovery_that_loses_power_anywhere_ends_whole() {
    for (update, sick) in [(true, false), (false, false), (false, true)] {
        // Interrupt the operation while the target is being checked, then the recovery everywhere.
        let prepare = |root: &std::path::Path| {
            let mut machine = if update {
                Machine::new(root)
            } else {
                updated(root)
            };
            if sick {
                machine.sick.insert(N1.into());
            }
            for point in 0.. {
                machine.effects = 0;
                machine.crash_at = Some(point);
                let run = |machine: &mut Machine| {
                    if update {
                        machine.update(true, N1)
                    } else {
                        machine.rollback()
                    }
                };
                catch_unwind(AssertUnwindSafe(|| run(&mut machine))).unwrap_err();
                if machine.record().state == State::Checking {
                    break;
                }
                machine.boot();
                machine.resume().unwrap();
                if !update && machine.record().previous.is_none() {
                    let sick = std::mem::take(&mut machine.sick);
                    machine.update(true, N1).unwrap();
                    machine.sick = sick;
                }
            }
            machine.boot();
            machine
        };
        let points = at_every_point(prepare, Machine::resume, |machine, point| {
            assert_entries_obey(machine);
            machine
                .resume()
                .unwrap_or_else(|why| panic!("point {point}: {why}"));
            let version = machine.record().installed.version;
            assert!(
                !sick || version == N,
                "point {point}: went back to a broken version"
            );
            let kept: &[&str] = if version == N1 { &[N, N1] } else { &[N] };
            machine.assert_installed(&version, kept);
        });
        assert!(points > 7, "only {points} points");
    }
}

/// Lose power at the first effect after which the record satisfies `reached`.
fn crash_when(
    machine: &mut Machine,
    action: impl Fn(&mut Machine) -> Result<Outcome, String>,
    reached: impl Fn(&ragon_update_rollback::Record) -> bool,
) {
    let root = machine.root.clone();
    let copy = root.with_extension("copy");
    for point in 0.. {
        let _ = fs::remove_dir_all(&copy);
        support::copy_tree(&root, &copy);
        machine.effects = 0;
        machine.crash_at = Some(point);
        catch_unwind(AssertUnwindSafe(|| action(machine)))
            .expect_err("the operation ended before the record got there");
        if reached(&machine.record()) {
            fs::remove_dir_all(&copy).unwrap();
            machine.boot();
            return;
        }
        fs::remove_dir_all(&root).unwrap();
        fs::rename(&copy, &root).unwrap();
        machine.boot();
    }
}

#[test]
fn b4_a_rollback_starts_again_only_once() {
    let checking = |record: &ragon_update_rollback::Record| record.state == State::Checking;
    for healthy in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let mut machine = updated(&root.path().join("machine"));
        if !healthy {
            machine.sick.insert(N1.into());
        }
        crash_when(&mut machine, Machine::rollback, checking);
        crash_when(&mut machine, Machine::resume, |record| {
            checking(record) && record.retries == 1
        });
        // The version that worked comes back; a broken one is not worth going back to.
        if healthy {
            assert!(matches!(machine.resume().unwrap(), Outcome::Returned(_)));
            machine.assert_installed(N1, &[N, N1]);
        } else {
            assert_eq!(machine.resume().unwrap(), Outcome::Done);
            machine.assert_installed(N, &[N]);
        }
    }
}

#[test]
fn b4_an_interrupted_return_is_not_tried_as_a_rollback_again() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(&root.path().join("machine"));
    machine.sick.insert(N.into());
    crash_when(&mut machine, Machine::rollback, |record| record.returning);
    machine.log.clear();
    assert!(matches!(machine.resume().unwrap(), Outcome::Returned(_)));
    assert!(
        !machine.log.contains(&format!("start {N}")),
        "{:?}",
        machine.log
    );
    machine.assert_installed(N1, &[N, N1]);
}

#[test]
fn b4_an_unreadable_record_starts_nothing() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    let good = fs::read_to_string(machine.layout.record()).unwrap();
    let broken = [
        String::new(),
        good[..good.len() / 2].into(),
        good.replace("\"format\": 0", "\"format\": 99"),
        good.replace("\"stable\"", "\"elsewhere\""),
        good.replace("\"stable\"", "\"held\""),
        good.replace("\"id\": \"0.9.13\"", "\"id\": \"../elsewhere\""),
    ];
    for text in broken {
        assert_ne!(text, good);
        fs::write(machine.layout.record(), &text).unwrap();
        machine.boot();
        assert_eq!(machine.running, None, "{text}");
        machine.alerts.clear();
        machine.resume().unwrap_err();
        assert_eq!(machine.alerts.len(), 1);
        machine.rollback().unwrap_err();
        machine.update(true, N2).unwrap_err();
        assert_eq!(fs::read_to_string(machine.layout.record()).unwrap(), text);
    }
    fs::remove_file(machine.layout.record()).unwrap();
    entry(&machine.layout).unwrap_err();
}

#[test]
fn b4_an_unguarded_start_refuses_before_the_hold() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    machine.guards = Err("the container ragon-search restarts on its own".into());
    machine.log.clear();
    refuses(&mut machine, &["ragon-search"], Machine::rollback);
    refuses(&mut machine, &["ragon-search"], |machine| {
        machine.update(true, N2)
    });
    assert!(machine.log.is_empty());
}

#[test]
fn b6_what_the_previous_version_needs_is_checked_first() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    machine.log.clear();
    let previous = machine.layout.generation(N);

    machine.images.remove("sha256:engine-0.9.12");
    refuses(
        &mut machine,
        &["image engine", "sha256:engine-0.9.12"],
        Machine::rollback,
    );
    machine.images.insert("sha256:engine-0.9.12".into());

    // Where links exist, a snapshot holds links into the model cache.
    let weights = if cfg!(unix) {
        "blob-0.9.12"
    } else {
        "0.9.12/weights"
    };
    let blob = root.path().join("models").join(weights);
    fs::rename(&blob, root.path().join("models/away")).unwrap();
    refuses(
        &mut machine,
        &["model main revision 0.9.12"],
        Machine::rollback,
    );
    fs::rename(root.path().join("models/away"), &blob).unwrap();

    let program = previous.join("ragon-web");
    let good = fs::read(&program).unwrap();
    fs::write(&program, "#!/bin/sh\necho other\n").unwrap();
    refuses(&mut machine, &["ragon-web was changed"], Machine::rollback);
    fs::write(&program, good).unwrap();
    fs::write(previous.join("extra"), "").unwrap();
    refuses(&mut machine, &["extra was added"], Machine::rollback);
    fs::remove_file(previous.join("extra")).unwrap();

    for (name, format, words) in [
        ("accounts.db", "8", "cannot read accounts.db"),
        ("new.db", "1", "does not know"),
    ] {
        let good = machine.stores.clone();
        machine
            .stores
            .as_mut()
            .unwrap()
            .insert(name.into(), vec![format.into()]);
        refuses(&mut machine, &[words], Machine::rollback);
        machine.stores = good;
    }
    let good = std::mem::replace(
        &mut machine.stores,
        Err("accounts.db is not readable".into()),
    );
    refuses(&mut machine, &["not readable"], Machine::rollback);
    machine.stores = good;

    assert!(
        machine.log.is_empty(),
        "a service was touched: {:?}",
        machine.log
    );
    assert_eq!(machine.rollback().unwrap(), Outcome::Done);
}

#[test]
fn b6_a_running_job_ends_the_attempt() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    machine.job = Some("a Night Shift job is running".into());
    machine.log.clear();
    let why = machine.rollback().unwrap_err();
    assert!(
        why.contains("Night Shift") && why.contains("0.9.13 stays installed"),
        "{why}"
    );
    assert!(!machine.log.contains(&"stop".into()), "{:?}", machine.log);
    machine.assert_installed(N1, &[N, N1]);
    machine.job = None;
    assert_eq!(machine.rollback().unwrap(), Outcome::Done);
}

#[test]
fn b6_a_store_that_changes_until_the_hold_returns_to_the_installed_version() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    machine.store_after_stop = Some("8".into());
    assert!(
        matches!(machine.rollback().unwrap(), Outcome::Returned(why) if why.contains("cannot read accounts.db"))
    );
    assert!(!machine.log.contains(&"start 0.9.12".into()));
    machine.assert_installed(N1, &[N, N1]);
}

#[test]
fn b7_the_question() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    let before = machine.files();
    for (args, answer, words) in [
        (&["--rollback"][..], None, "--yes"),
        (&["--rollback"], Some("\n"), "Nothing was changed"),
        (&["--rollback"], Some("n\n"), "Nothing was changed"),
        (&["--rollback"], Some(""), "Nothing was changed"),
    ] {
        let (code, out) = machine.cli(true, args, answer);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains(words), "{out}");
        assert_eq!(machine.files(), before);
    }
    let (code, out) = machine.cli(true, &["--rollback", "--check", "--json"], None);
    let plan: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        (code, &plan["installed"], &plan["previous"]),
        (0, &N1.into(), &N.into())
    );
    assert_eq!(machine.files(), before);

    let (code, out) = machine.cli(true, &["--rollback"], Some("y\n"));
    assert_eq!(code, 0, "{out}");
    for words in [
        "Installed: 0.9.13. Previous: 0.9.12.",
        "ragon-web, ragon-engine",
        "will load",
        "not rolled back",
    ] {
        assert!(out.contains(words), "{out}");
    }
    machine.assert_installed(N, &[N]);

    let (code, out) = machine.cli(true, &["--rollback", "--yes"], None);
    assert_eq!(code, 1);
    assert!(out.contains("no previous version"), "{out}");
    machine.assert_installed(N, &[N]);
}

#[test]
fn d1_the_offer_for_admin_names_both_versions_and_what_stops() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(root.path());
    let offer = |machine: &mut Machine, enabled| -> serde_json::Value {
        let (code, out) = machine.cli(enabled, &["--offer"], None);
        assert_eq!(code, 0, "{out}");
        serde_json::from_str(&out).unwrap()
    };
    // Set up, and nothing was updated yet.
    let first = offer(&mut machine, true);
    assert_eq!(
        (&first["state"], &first["previous"], &first["stops"]),
        (
            &"stable".into(),
            &serde_json::Value::Null,
            &serde_json::Value::Null
        )
    );
    assert_eq!(machine.update(true, N1).unwrap(), Outcome::Done);
    let before = machine.files();
    assert_eq!(
        offer(&mut machine, true),
        serde_json::json!({
            "state": "stable",
            "enabled": true,
            "installed": { "id": N1, "version": N1 },
            "previous": { "id": N, "version": N },
            "stops": ["ragon-web", "ragon-engine"],
            "model_loads": true,
            "needs_administrator": true,
        })
    );
    let off = offer(&mut machine, false);
    assert_eq!(
        (&off["enabled"], &off["stops"]),
        (&false.into(), &serde_json::Value::Null)
    );
    assert_eq!(machine.files(), before);
    machine.rollback().unwrap();
    let alone = offer(&mut machine, true);
    assert_eq!(
        (&alone["previous"], &alone["stops"]),
        (&serde_json::Value::Null, &serde_json::Value::Null)
    );
    fs::remove_file(machine.layout.record()).unwrap();
    assert_eq!(
        offer(&mut machine, true),
        serde_json::json!({ "state": "none", "enabled": true })
    );
}

#[test]
fn d9_a_confirmed_rollback_goes_only_to_the_version_it_names() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    machine.update(true, N2).unwrap();
    let before = machine.files();
    let (code, out) = machine.cli(true, &["--rollback", "--yes", &format!("--to={N}")], None);
    assert!(
        code == 1 && out.contains("no longer the confirmed one"),
        "{out}"
    );
    // Without the confirmation it names nothing.
    let to = format!("--to={N1}");
    for args in [
        vec!["--rollback", &to],
        vec!["--rollback", "--check", &to],
        vec!["--resume", &to],
    ] {
        assert_eq!(machine.cli(true, &args, None).0, 2, "{args:?}");
    }
    assert_eq!(machine.files(), before);
    let (code, out) = machine.cli(true, &["--rollback", "--yes", &to], None);
    assert_eq!(code, 0, "{out}");
    machine.assert_installed(N1, &[N1]);
}

fn answer(machine: &mut Machine, job: &str) -> serde_json::Value {
    let (code, out) = machine.cli(true, &[&format!("--answer={job}")], None);
    assert_eq!(code, 0, "{out}");
    serde_json::from_str(&out).unwrap()
}

fn waits() -> serde_json::Value {
    serde_json::json!({ "ended": false })
}

fn asked_by_job(machine: &mut Machine, to: &str, job: &str) -> (i32, String) {
    let (to, job) = (format!("--to={to}"), format!("--job={job}"));
    machine.cli(true, &["--rollback", "--yes", &to, &job], None)
}

/// Tracker #1835: Admin hears how its own rollback ended, also a refusal after it was started.
#[test]
fn the_admin_job_that_asked_gets_the_answer() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    machine.update(true, N2).unwrap();
    assert_eq!(answer(&mut machine, "job-1"), waits());

    let installed = machine.record();
    let (code, out) = asked_by_job(&mut machine, N, "job-1");
    assert_eq!(code, 1, "{out}");
    let refused = answer(&mut machine, "job-1");
    assert_eq!(
        (&refused["ended"], &refused["done"], &refused["changed"]),
        (&true.into(), &false.into(), &false.into())
    );
    let line = refused["line"].as_str().unwrap();
    assert!(line.contains("no longer the confirmed one"), "{line}");
    assert_eq!(out.trim_end(), line);
    assert_eq!(machine.record(), installed);
    assert_eq!(answer(&mut machine, "job-2"), waits());

    let (code, out) = asked_by_job(&mut machine, N1, "job-2");
    assert_eq!(code, 0, "{out}");
    machine.assert_installed(N1, &[N1]);
    let done = answer(&mut machine, "job-2");
    assert_eq!(
        done,
        serde_json::json!({ "ended": true, "done": true, "changed": true, "line": out.trim_end() })
    );
    assert_eq!(answer(&mut machine, "job-1"), waits());
}

#[test]
fn a_rollback_that_goes_back_is_no_success_for_its_job() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    machine.sick.insert(N.into());
    let (code, out) = asked_by_job(&mut machine, N, "job-1");
    let told = answer(&mut machine, "job-1");
    assert_eq!(
        told,
        serde_json::json!({ "ended": true, "done": code == 0, "changed": false, "line": out.trim_end() })
    );
    assert_eq!(code, 1, "{out}");
}

/// Without its kept answer, a job is told from the record.
fn answer_of_the_record(machine: &mut Machine, job: &str) -> serde_json::Value {
    fs::remove_file(machine.layout.state.join("rollback-answer.json")).unwrap();
    answer(machine, job)
}

/// Tracker #1913: that a version changed and that it is healthy are two answers.
#[test]
fn a_job_hears_that_the_version_changed_although_it_is_unhealthy() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    machine.sick.extend([N.to_string(), N1.to_string()]);
    let (code, out) = asked_by_job(&mut machine, N, "job-1");
    assert_eq!(code, 1, "{out}");
    machine.assert_installed(N, &[N]);
    assert_eq!(
        answer(&mut machine, "job-1"),
        serde_json::json!({ "ended": true, "done": false, "changed": true, "line": out.trim_end() })
    );
    let found = answer_of_the_record(&mut machine, "job-1");
    assert_eq!(
        (&found["done"], &found["changed"]),
        (&false.into(), &true.into()),
        "{found}"
    );
}

/// Files outside the versions may be half restored, so neither yes nor no would be true.
#[test]
fn a_job_whose_rollback_needs_repair_hears_no_claim_about_the_version() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    let saved = machine.layout.state.join("saved").join(N).join("0");
    machine.damaged_after_stop = Some(saved);
    let (code, out) = asked_by_job(&mut machine, N, "job-1");
    assert_eq!((code, machine.record().state), (1, State::Repair), "{out}");
    for found in [
        answer(&mut machine, "job-1"),
        answer_of_the_record(&mut machine, "job-1"),
    ] {
        assert_eq!(found["done"], false, "{found}");
        assert_eq!(found.get("changed"), Some(&serde_json::Value::Null));
    }
    // Another job is refused, and that changes nothing.
    asked_by_job(&mut machine, N, "job-2");
    assert_eq!(answer(&mut machine, "job-2")["changed"], false);
}

/// The next boot finishes a rollback without knowing the job, and its answer is still the job's.
#[test]
fn the_job_gets_its_answer_after_a_power_loss_anywhere() {
    for sick in [false, true] {
        a_power_loss_anywhere_leaves_the_job_its_answer(sick);
    }
}

fn a_power_loss_anywhere_leaves_the_job_its_answer(sick: bool) {
    let prepare = |root: &std::path::Path| {
        let mut machine = updated(root);
        if sick {
            machine.sick.extend([N.to_string(), N1.to_string()]);
        }
        machine
    };
    let ask = |machine: &mut Machine| {
        asked_by_job(machine, N, "job-1");
        Ok(Outcome::Done)
    };
    let (told, silent) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
    at_every_point(prepare, ask, |machine, point| {
        let asked = machine.record().asked_by == "Admin job job-1";
        let early = answer(machine, "job-1");
        if machine.record().state != State::Stable {
            assert_eq!(early, waits(), "point {point}");
        }
        machine
            .resume()
            .unwrap_or_else(|why| panic!("point {point}: {why}"));
        let found = answer(machine, "job-1");
        if !asked {
            // It never began, so nothing speaks for the job: Admin says that there was no answer.
            machine.assert_installed(N1, &[N, N1]);
            assert_eq!(found, waits(), "point {point}");
            silent.set(silent.get() + 1);
            return;
        }
        let back = machine.record().installed.version == N;
        assert_eq!(found["ended"], true, "point {point}");
        assert_eq!(found["done"], back && !sick, "point {point}: {found}");
        assert_eq!(found["changed"], back, "point {point}: {found}");
        assert_eq!(answer(machine, "job-2"), waits());
        told.set(told.get() + 1);
    });
    assert!(told.get() > 15 && silent.get() > 0, "{told:?} {silent:?}");
}

#[test]
fn only_a_confirmed_rollback_can_name_a_job() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    let before = machine.files();
    let to = format!("--to={N}");
    let long = format!("--job={}", "a".repeat(65));
    for args in [
        vec!["--rollback", "--yes", "--job=job-1"],
        vec!["--rollback", &to, "--job=job-1"],
        vec!["--rollback", "--yes", &to, "--job="],
        vec!["--rollback", "--yes", &to, "--job=../x"],
        vec!["--rollback", "--yes", &to, &long],
        vec!["--resume", "--job=job-1"],
    ] {
        assert_eq!(machine.cli(true, &args, None).0, 2, "{args:?}");
    }
    assert_eq!(machine.files(), before);
}

#[test]
fn b7_the_answer_counts_only_for_the_versions_it_named() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    let layout = machine.layout.clone();
    let plan = Engine {
        layout: &layout,
        host: &mut machine,
        enabled: true,
    }
    .plan()
    .unwrap();
    machine.update(true, N2).unwrap();
    let mut engine = Engine {
        layout: &layout,
        host: &mut machine,
        enabled: true,
    };
    assert!(
        engine
            .rollback(&plan, "test")
            .unwrap_err()
            .contains("changed since the question")
    );
    machine.assert_installed(N2, &[N1, N2]);
}

#[test]
fn b8_the_rescue_program_works_when_the_launcher_does_not() {
    let root = tempfile::tempdir().unwrap();
    let machine = updated(root.path());
    let launcher = machine.layout.generation(N1).join("ragon");
    fs::write(&launcher, "#!/bin/sh\nexit 1\n").unwrap();

    // cargo builds the examples in the profile folder; how far below it a test program lies depends
    // on cargo's version.
    let tests = std::env::current_exe().unwrap();
    let rescue = tests
        .ancestors()
        .map(|folder| folder.join(format!("examples/rescue_fixture{EXE_SUFFIX}")))
        .find(|program| program.is_file())
        .expect("build the example first: cargo test runs it, cargo test --test does not");
    // Without a network where the kernel lets an ordinary user make an empty one.
    let isolated = Command::new("unshare")
        .args(["-cn", "true"])
        .status()
        .is_ok_and(|status| status.success());
    let mut command = if isolated {
        let mut command = Command::new("unshare");
        command.arg("-cn").arg(&rescue);
        command
    } else {
        eprintln!("no network namespace here: the rollback runs with the network on");
        Command::new(&rescue)
    };
    let output = command
        .arg(root.path())
        .args(["--rollback", "--yes"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let mut machine = Machine::open_at(root.path());
    machine.boot();
    machine.assert_installed(N, &[N]);
}

#[test]
fn a_version_that_fails_its_check_is_replaced_by_the_one_before() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(root.path());
    machine.sick.insert(N1.into());
    assert!(matches!(
        machine.update(true, N1).unwrap(),
        Outcome::Returned(_)
    ));
    machine.assert_installed(N, &[N]);

    machine.sick.clear();
    machine.update(true, N1).unwrap();
    machine.sick.insert(N.into());
    assert!(matches!(machine.rollback().unwrap(), Outcome::Returned(_)));
    machine.assert_installed(N1, &[N, N1]);

    // Neither is healthy: the target stays, somebody is told, and nothing more is tried.
    machine.sick.insert(N1.into());
    machine.alerts.clear();
    assert!(matches!(machine.rollback().unwrap(), Outcome::Unhealthy(_)));
    machine.assert_installed(N, &[N]);
    assert_eq!(
        (machine.record().result.as_str(), machine.alerts.len()),
        ("unhealthy", 1)
    );
}

#[test]
fn a_missing_set_of_copies_refuses_before_the_hold() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    fs::remove_dir_all(machine.layout.state.join("saved").join(N)).unwrap();
    machine.log.clear();
    refuses(&mut machine, &["saved"], Machine::rollback);
    assert!(machine.log.is_empty());
}

#[test]
fn a_copy_that_cannot_be_restored_starts_nothing() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    machine.damaged_after_stop = Some(machine.layout.state.join("saved").join(N).join("0"));
    machine.alerts.clear();
    assert!(machine.rollback().unwrap_err().contains("needs repair"));
    assert_eq!(machine.record().state, State::Repair);
    assert_eq!((machine.running.clone(), machine.alerts.len()), (None, 1));
    machine.boot();
    assert_eq!(machine.running, None);
    machine.resume().unwrap_err();
}

#[test]
fn only_one_operation_at_a_time() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    for lock in [
        machine.layout.state.join("update.lock"),
        machine.layout.install_lock.clone(),
    ] {
        let file = fs::File::open(&lock).unwrap();
        file.lock().unwrap();
        refuses(
            &mut machine,
            &["another update or rollback is running"],
            Machine::rollback,
        );
        // Closing is not enough: a program another test starts just now may have inherited the file.
        file.unlock().unwrap();
    }
    assert_eq!(machine.rollback().unwrap(), Outcome::Done);
}

/// Tracker #3867: what a user can have written is neither put back nor added to, and nothing stops for it.
#[test]
fn a_saved_copy_that_a_user_can_write_is_not_used() {
    for theirs in ["saved", "saved/0.9.12", "index.json", "saved/0.9.12/0"] {
        let root = tempfile::tempdir().unwrap();
        let mut machine = updated(root.path());
        machine.theirs = Some(theirs);
        machine.log.clear();
        refuses(&mut machine, &[theirs], Machine::rollback);
        let source = machine.unpack(N2);
        refuses(&mut machine, &[theirs], |machine| machine.update(true, N2));
        fs::remove_dir_all(source).unwrap();
        assert!(machine.log.is_empty(), "{theirs}: {:?}", machine.log);
        machine.theirs = None;
        assert_eq!(machine.rollback().unwrap(), Outcome::Done, "{theirs}");
    }
}

/// Tracker #3867: the boot job finishes a rollback that was cut off, and reads the copies again.
#[test]
fn an_interrupted_rollback_restores_nothing_that_a_user_can_write() {
    let root = tempfile::tempdir().unwrap();
    let other = root.path().join("of somebody else");
    fs::write(&other, "stays").unwrap();
    let mut machine = updated(&root.path().join("machine"));
    crash_when(&mut machine, Machine::rollback, |record| {
        record.state == State::Held
    });
    let index = machine
        .layout
        .state
        .join("saved")
        .join(N)
        .join("index.json");
    let planted = serde_json::json!([{ "path": other, "file": null }]);
    fs::write(&index, planted.to_string()).unwrap();
    machine.theirs = Some("saved/0.9.12/index.json");
    let _ = machine.resume();
    let kept = fs::read_to_string(&other).expect("the file of somebody else is gone");
    assert_eq!(kept, "stays");
    assert_ne!(machine.record().installed.version, N);
}

/// Tracker #3867: a service that still runs goes on when what was cut off can neither go on nor go back.
#[test]
fn an_interrupted_operation_that_cannot_go_back_stops_nothing() {
    type Way = fn(&mut Machine);
    let ways: [(&str, Way, &[&str]); 5] = [
        (
            "a rollback before its first stop",
            |machine| crash_when(machine, Machine::rollback, is_held),
            &[N, N1],
        ),
        (
            "an update before its first stop",
            |machine| crash_when(machine, |machine| machine.update(true, N2), is_held),
            &[N1],
        ),
        (
            "an update on its way back",
            |machine| {
                machine.sick.insert(N2.into());
                let update = |machine: &mut Machine| machine.update(true, N2);
                crash_when(machine, update, |record| record.returning);
            },
            &[N1],
        ),
        (
            "a rollback for the second time",
            |machine| crash_twice(machine),
            &[N1],
        ),
        (
            "a rollback from a broken version for the second time",
            |machine| {
                machine.sick.insert(N1.into());
                crash_twice(machine);
            },
            &[N, N1],
        ),
    ];
    for (name, way, changed) in ways {
        for theirs in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let mut machine = updated(&root.path().join("machine"));
            way(&mut machine);
            if theirs {
                machine.theirs = Some("saved");
            } else {
                for version in changed {
                    let copy = machine.layout.state.join("saved").join(version).join("0");
                    assert!(copy.is_file(), "{name}: {}", copy.display());
                    fs::write(copy, "changed").unwrap();
                }
            }
            // The power stayed on: only the program that did the work is gone.
            machine.running = Some(N1.into());
            machine.log.clear();
            let bridge = fs::read(machine.root.join("bridge.json")).unwrap();
            let why = machine.resume().unwrap_err();
            assert!(
                why.contains("a saved file could not be restored"),
                "{name}: {why}"
            );
            assert_eq!(machine.running.as_deref(), Some(N1), "{name}: {why}");
            assert!(machine.log.is_empty(), "{name}: {:?}", machine.log);
            assert_eq!(machine.record().state, State::Repair, "{name}");
            let now = fs::read(machine.root.join("bridge.json")).unwrap();
            assert_eq!(now, bridge, "{name}");
        }
    }
}

#[test]
fn an_interrupted_update_checks_the_destination_before_stopping() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(&root.path().join("machine"));
    let folder = machine.root.join("units");
    fs::create_dir(&folder).unwrap();
    let service = folder.join("new.service");
    crash_when(
        &mut machine,
        |machine| machine.update_with_service(true, N2, service.clone()),
        is_held,
    );
    // The update saved the absence of the new service file.
    #[cfg(unix)]
    {
        fs::remove_dir(&folder).unwrap();
        fs::write(&folder, "occupied").unwrap();
    }
    #[cfg(windows)]
    {
        // Windows can report a child below a plain file as missing. A junction
        // pointing back to itself gives a lookup error distinct from absence.
        let made = Command::new("cmd.exe")
            .current_dir(&machine.root)
            .args(["/d", "/c", "mklink", "/J", "lookup", "units"])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        fs::remove_dir(&folder).unwrap();
        fs::rename(machine.root.join("lookup"), &folder).unwrap();
    }
    assert_ne!(
        fs::symlink_metadata(&service).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    machine.running = Some(N1.into());
    machine.log.clear();
    let bridge = machine.root.join("bridge.json");
    let before = fs::read(&bridge).unwrap();

    let why = machine.resume().unwrap_err();
    assert_eq!(machine.running.as_deref(), Some(N1), "{why}");
    assert!(machine.log.is_empty(), "{:?}", machine.log);
    assert_eq!(machine.record().state, State::Repair);
    assert_eq!(fs::read(bridge).unwrap(), before);
}

fn is_held(record: &ragon_update_rollback::Record) -> bool {
    record.state == State::Held
}

fn crash_twice(machine: &mut Machine) {
    crash_when(machine, Machine::rollback, |record| {
        record.state == State::Checking
    });
    crash_when(machine, Machine::resume, |record| {
        record.state == State::Checking && record.retries == 1
    });
}

/// Tracker #3867: the launch record of the version to go back to is read before the stop, too.
#[test]
fn an_interrupted_update_without_its_way_back_stops_nothing() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(&root.path().join("machine"));
    crash_when(&mut machine, |machine| machine.update(true, N2), is_held);
    fs::remove_file(machine.layout.generation(N1).join("manifest.json")).unwrap();
    machine.running = Some(N1.into());
    machine.log.clear();
    let why = machine.resume().unwrap_err();
    assert_eq!(machine.running.as_deref(), Some(N1), "{why}");
    assert!(machine.log.is_empty(), "{:?}", machine.log);
    assert_eq!(machine.record().state, State::Repair);
}

/// Tracker #3867: a new rollback reads every saved copy before it stops anything.
#[test]
fn a_rollback_with_a_changed_copy_is_refused_before_the_stop() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(root.path());
    let copy = machine.layout.state.join("saved").join(N).join("0");
    let good = fs::read(&copy).unwrap();
    fs::write(&copy, "changed").unwrap();
    machine.log.clear();
    refuses(&mut machine, &["was changed"], Machine::rollback);
    assert!(machine.log.is_empty(), "{:?}", machine.log);
    fs::write(&copy, good).unwrap();
    assert_eq!(machine.rollback().unwrap(), Outcome::Done);
}

/// Tracker #3867: only the copy of the target is broken, so the version from before comes back.
#[test]
fn an_interrupted_rollback_with_a_changed_copy_goes_back() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(&root.path().join("machine"));
    crash_when(&mut machine, Machine::rollback, is_held);
    fs::write(
        machine.layout.state.join("saved").join(N).join("0"),
        "changed",
    )
    .unwrap();
    assert!(matches!(machine.resume().unwrap(), Outcome::Returned(_)));
    machine.assert_installed(N1, &[N, N1]);
}

/// `ragon-admin server start` can make other containers than the release names. Those of the moment when a
/// version is left are the ones it comes back with.
#[test]
fn a_version_comes_back_only_with_the_images_it_was_left_with() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(root.path());
    let own = |id: &str| {
        let images = BTreeMap::from([("engine".to_string(), id.to_string())]);
        Some(Launch {
            images,
            ..Launch::default()
        })
    };
    machine.containers = own("sha256:own");
    machine.update(true, N1).unwrap();
    refuses(
        &mut machine,
        &["image engine", "sha256:own"],
        Machine::rollback,
    );
    machine.images.insert("sha256:own".into());
    // What a failed rollback returns to is written down as well.
    machine.containers = own("sha256:other");
    machine.sick.insert(N.into());
    assert!(matches!(machine.rollback(), Ok(Outcome::Returned(_))));
    assert_eq!(machine.containers, own("sha256:other"));
}

/// #4156: the containers of the target cannot be written down, so nothing of it was started. That is no failed
/// health check: the rollback from a broken version does not end on it, and nothing is deleted.
#[test]
fn a_rollback_whose_containers_cannot_be_written_down_does_not_end_on_its_target() {
    let own = |id: &str| {
        let images = BTreeMap::from([("engine".to_string(), id.to_string())]);
        Some(Launch {
            images,
            ..Launch::default()
        })
    };
    let prepare = |root: &std::path::Path| {
        let mut machine = Machine::new(root);
        machine.images.insert("sha256:own".into());
        machine.containers = own("sha256:own");
        machine.update(true, N1).unwrap();
        machine.containers = own("sha256:other");
        machine.sick.insert(N1.into());
        machine.log.clear();
        machine
    };
    let root = tempfile::tempdir().unwrap();
    let mut machine = prepare(root.path());
    machine.no_hand_over = 1;
    let result = machine.rollback();
    assert!(
        matches!(&result, Ok(Outcome::Returned(why)) if why.contains("could not be written down")),
        "{result:?}"
    );
    machine.assert_installed(N1, &[N, N1]);
    assert_eq!(machine.containers, own("sha256:other"));
    assert!(!machine.log.contains(&format!("start {N}")));
    // The way back is still there.
    assert_eq!(machine.rollback().unwrap(), Outcome::Done);
    machine.assert_installed(N, &[N]);
    assert_eq!(machine.containers, own("sha256:own"));

    // The version that was left cannot take its own back either: the operation stays open, with both.
    let root = tempfile::tempdir().unwrap();
    let mut machine = prepare(root.path());
    machine.no_hand_over = 2;
    let why = machine.rollback().unwrap_err();
    assert!(why.contains("Both versions are kept"), "{why}");
    let record = machine.record();
    assert_eq!((record.state, record.returning), (State::Held, true));
    assert!(record.leftovers.is_empty() && machine.running.is_none());
    for id in [N, N1] {
        assert!(machine.layout.generation(id).exists(), "{id}");
        let saved = machine.layout.state.join("saved").join(id);
        assert!(saved.join("kept").exists(), "{id}");
    }
    machine.boot();
    assert!(matches!(machine.resume(), Ok(Outcome::Returned(_))));
    machine.assert_installed(N1, &[N, N1]);
    assert_eq!(machine.containers, own("sha256:other"));
}

/// #4156: the same after the rollback was interrupted twice, when it would end on its target.
#[test]
fn an_interrupted_rollback_does_not_end_on_a_version_without_its_containers() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = updated(&root.path().join("machine"));
    machine.sick.insert(N1.into());
    let checking = |record: &ragon_update_rollback::Record| record.state == State::Checking;
    crash_when(&mut machine, Machine::rollback, checking);
    crash_when(&mut machine, Machine::resume, |record| {
        checking(record) && record.retries == 1
    });
    machine.no_hand_over = 1;
    assert!(matches!(machine.resume(), Ok(Outcome::Returned(_))));
    machine.assert_installed(N1, &[N, N1]);
}
