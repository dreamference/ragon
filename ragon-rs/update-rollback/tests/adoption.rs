//! R1 and the cases C1 to C5 of specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md §10: setting rollback up,
//! and the Mac and Windows layouts. The guards, the fence and the restart are stand-ins (#219 has the
//! real ones).

mod support;

use ragon_update_rollback::{
    Engine, FirstCopy, Folders, Installed, Layout, NOT_SET_UP, Operation, Outcome, Record, State,
    hand_over, program,
};
use std::fs;
use std::path::Path;
use support::{Machine, N, N1, N2, at_every_point, version_of};

type Kind = (&'static str, fn(&Path) -> Machine);
/// What an error says, and the fault that causes it.
type Failure = (&'static str, fn(&mut Machine));

const KINDS: [Kind; 5] = [
    ("Linux node", linux_node),
    ("Mac client", mac_client),
    ("Mac node", mac_node),
    ("Windows client", windows_client),
    ("Windows node", windows_node),
];

/// `programs`: where an installer puts each program, and its name in a generation.
fn at(
    root: &Path,
    layout: fn(&Folders, &Installed) -> Layout,
    installed: &Installed,
    programs: &[(&str, &str)],
) -> Machine {
    let folders = Folders {
        generations: root.join("generations"),
        state: root.join("state"),
    };
    // The layout lists only what is there.
    for (path, _) in programs {
        fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        fs::write(root.join(path), "").unwrap();
    }
    let mut layout = layout(&folders, installed);
    layout.reserve_bytes = 1 << 20;
    let names: Vec<&str> = programs.iter().map(|(_, name)| *name).collect();
    let mut machine = Machine::with_layout(root, layout, &names);
    machine.install_programs(N);
    machine
}

fn linux_node(root: &Path) -> Machine {
    let share = "home/.local/share/dreamference";
    let installed = Installed {
        client: Some(root.join(share).join("ragon/bin")),
        venv: Some(root.join(share).join("venv")),
        user: Some("1000".into()),
        ..Installed::default()
    };
    #[cfg(unix)]
    {
        let bin = root.join(share).join("venv/bin");
        fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink("python3", bin.join("python")).unwrap();
    }
    let programs = [
        (
            "home/.local/share/dreamference/ragon/bin/ragon",
            "client/ragon",
        ),
        (
            "home/.local/share/dreamference/ragon/plugins-mirror.tar.zst",
            "plugins-mirror.tar.zst",
        ),
        (
            "home/.local/share/dreamference/venv/bin/python3",
            "venv/bin/python3",
        ),
    ];
    at(root, Layout::unix, &installed, &programs)
}

fn mac_client(root: &Path) -> Machine {
    let installed = Installed {
        client: Some(root.join("home/.local/share/dreamference/ragon")),
        app: Some(root.join("Applications/Ragon.app")),
        user: Some("501".into()),
        ..Installed::default()
    };
    let programs = [
        ("home/.local/share/dreamference/ragon/ragon", "client/ragon"),
        (
            "home/.local/share/dreamference/plugins-mirror.tar.zst",
            "plugins-mirror.tar.zst",
        ),
        (
            "Applications/Ragon.app/Contents/MacOS/Ragon",
            "app/Contents/MacOS/Ragon",
        ),
    ];
    at(root, Layout::unix, &installed, &programs)
}

fn mac_node(root: &Path) -> Machine {
    let installed = Installed {
        client: Some(root.join("home/.local/share/dreamference/ragon")),
        node: Some(root.join("usr/local/lib/ragon")),
        ..Installed::default()
    };
    // As the installer: the engine is found through a link that names its version.
    #[cfg(unix)]
    {
        let node = root.join("usr/local/lib/ragon");
        fs::create_dir_all(node.join("engine-0.9.12")).unwrap();
        std::os::unix::fs::symlink("engine-0.9.12", node.join("engine")).unwrap();
    }
    let programs = [
        ("usr/local/lib/ragon/bin/ragon", "node/ragon"),
        (
            "usr/local/lib/ragon/engine/ragon-serve",
            "engine/ragon-serve",
        ),
        ("home/.local/share/dreamference/ragon/ragon", "client/ragon"),
    ];
    at(root, Layout::unix, &installed, &programs)
}

fn windows_client(root: &Path) -> Machine {
    let installed = Installed {
        client: Some(root.join("Local/Programs/Ragon/bin")),
        app: Some(root.join("Local/Programs/Ragon/App")),
        user: Some("S-1-5-21-1".into()),
        ..Installed::default()
    };
    let programs = [
        ("Local/Programs/Ragon/bin/ragon.exe", "client/ragon.exe"),
        (
            "Local/Programs/Ragon/plugins-mirror.tar.zst",
            "plugins-mirror.tar.zst",
        ),
        ("Local/Programs/Ragon/App/Ragon.exe", "app/Ragon.exe"),
    ];
    at(root, Layout::windows, &installed, &programs)
}

/// The model of a sidecar in the node's model store, and a large model beside it.
const MODEL: &str = "Ragon/models/whisper/ggml-small.bin";
const LARGE: &str = "Ragon/models/large.safetensors";

fn windows_node(root: &Path) -> Machine {
    for (file, content) in [
        (MODEL, "the model of N"),
        (LARGE, "no sidecar names it"),
        (
            "Program Files/Ragon/current/bin/sidecars/voice.json",
            r#"{"id":"voice","argv":["{bin}/voice.exe","-m","{models}/whisper/ggml-small.bin","{models}/none"]}"#,
        ),
    ] {
        let file = root.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, content).unwrap();
    }
    let installed = Installed {
        node: Some(root.join("Program Files/Ragon")),
        ..Installed::default()
    };
    let programs = [
        (
            "Program Files/Ragon/current/bin/ragon.exe",
            "node/bin/ragon.exe",
        ),
        (
            "Program Files/Ragon/current/engine/ragon-serve.exe",
            "node/engine/ragon-serve.exe",
        ),
        (
            "Program Files/Ragon/plugins-mirror.tar.zst",
            "node-plugins-mirror.tar.zst",
        ),
    ];
    at(root, Layout::windows, &installed, &programs)
}

/// The part and the file below it. The mirror is a part without a file.
fn split(name: &str) -> (&str, &str) {
    name.split_once('/').unwrap_or((name, ""))
}

/// What a service entry, a command and the app start, by both ways in.
fn assert_starts(machine: &Machine, version: &str) {
    for name in &machine.programs {
        let (part, file) = split(name);
        let path = program(&machine.layout, part, file).unwrap();
        assert_eq!(version_of(&path).unwrap(), version, "{name}");
        let own = machine.old_program(name);
        let next = hand_over(&machine.layout, &own).unwrap().unwrap_or(own);
        assert_eq!(version_of(&next).unwrap(), version, "{name}");
        assert_eq!(hand_over(&machine.layout, &path).unwrap(), None, "{name}");
    }
}

/// Tracker #1957: somebody has put a link into the state folder before the set-up closes it.
#[cfg(unix)]
#[test]
fn the_set_up_does_not_follow_a_link_at_the_name_of_the_preallocated_file() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = linux_node(root.path());
    let theirs = root.path().join("notes");
    fs::write(&theirs, "theirs").unwrap();
    let reserve = machine.layout.state.join("reserve");
    fs::create_dir_all(&machine.layout.state).unwrap();
    std::os::unix::fs::symlink(&theirs, &reserve).unwrap();
    assert_eq!(machine.adopt(true), Ok(Outcome::Restart));
    assert_eq!(fs::read_to_string(&theirs).unwrap(), "theirs");
    let made = fs::symlink_metadata(&reserve).unwrap();
    assert!(made.is_file());
    assert_eq!(made.len(), machine.layout.reserve_bytes);
}

/// Rollback was never set up, or all of it is gone again.
fn assert_untouched(machine: &Machine) {
    assert!(!machine.guarded && !machine.closed && machine.firewall().is_empty());
    assert!(!machine.layout.record().exists());
    assert!(!machine.layout.state.join("reserve").exists());
    assert!(!machine.layout.generation(N).exists());
    for name in &machine.programs {
        let own = machine.old_program(name);
        assert_eq!(hand_over(&machine.layout, &own).unwrap(), None);
    }
}

#[test]
fn c1_every_layout_updates_and_rolls_back() {
    for (kind, prepare) in KINDS {
        let root = tempfile::tempdir().unwrap();
        let mut machine = prepare(root.path());
        machine.set_up();
        machine.assert_installed(N, &[N]);
        assert_starts(&machine, N);
        assert_eq!(machine.update(true, N1), Ok(Outcome::Done), "{kind}");
        machine.assert_installed(N1, &[N, N1]);
        assert_starts(&machine, N1);
        assert_eq!(machine.rollback(), Ok(Outcome::Done), "{kind}");
        machine.restart();
        machine.assert_installed(N, &[N]);
        assert_starts(&machine, N);
    }
}

#[test]
fn a_firewall_that_takes_no_rule_stops_the_set_up_and_an_update_and_nothing_else() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = windows_node(root.path());
    machine.no_rules = Some("the firewall is off".into());
    let outcome = machine.adopt(true);
    let said = format!("{outcome:?}");
    assert!(said.contains("the firewall is off"), "{said}");
    assert_untouched(&machine);

    machine.no_rules = None;
    machine.set_up();
    machine.no_rules = Some("the firewall is off".into());
    let why = machine.update(true, N1).unwrap_err();
    assert!(why.contains("the firewall is off"), "{why}");
    let stopped = machine.log.iter().any(|step| step == "stop");
    assert!(!stopped, "{:?}", machine.log);
}

#[test]
fn a_windows_node_keeps_the_models_that_its_sidecars_name() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = windows_node(root.path());
    machine.set_up();
    let store = root.path().join(MODEL);
    // A later version brings another one into the store.
    fs::write(&store, "a newer model").unwrap();
    let models = machine.layout.generation(N).join("sidecar-models");
    let kept = models.join("whisper/ggml-small.bin");
    assert_eq!(fs::read_to_string(&kept).unwrap(), "the model of N");
    assert_eq!(fs::read_dir(&models).unwrap().count(), 1);
    machine.assert_installed(N, &[N]);

    // A kept version with another model than its own is no way back.
    assert_eq!(machine.update(true, N1), Ok(Outcome::Done));
    fs::remove_file(&kept).unwrap();
    fs::write(&kept, "damaged").unwrap();
    let why = machine.rollback().unwrap_err();
    assert!(why.contains("ggml-small.bin"), "{why}");
    assert_eq!(fs::read_to_string(&store).unwrap(), "a newer model");
}

#[test]
fn the_undo_of_a_windows_node_leaves_its_model_store() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = windows_node(root.path());
    assert_eq!(machine.adopt(true), Ok(Outcome::Restart));
    machine.restart();
    // Somebody replaced the model after it was copied.
    fs::write(root.path().join(MODEL), "a newer model").unwrap();
    assert!(matches!(machine.resume(), Ok(Outcome::Returned(_))));
    assert_untouched(&machine);
    for (file, content) in [(MODEL, "a newer model"), (LARGE, "no sidecar names it")] {
        assert_eq!(fs::read_to_string(root.path().join(file)).unwrap(), content);
    }
}

#[test]
fn c2_with_the_switch_off_nothing_is_set_up() {
    for (_, prepare) in KINDS {
        let root = tempfile::tempdir().unwrap();
        let mut machine = prepare(root.path());
        assert!(machine.adopt(false).unwrap_err().contains("is off"));
        assert!(!machine.layout.state.exists() && !machine.layout.generations.exists());
        let (code, line) = machine.cli(false, &["--rollback"], None);
        assert_eq!((code, line.lines().count()), (1, 1));
        assert!(line.contains("is off"), "{line}");
        assert_untouched(&machine);
        // The updater of today still works.
        machine.old_updater(N1, usize::MAX).unwrap();
        assert!(machine.old_versions().iter().all(|version| version == N1));
    }
}

#[test]
fn c3_no_layout_is_left_between_two_versions() {
    for (kind, prepare) in KINDS {
        let set_up = |root: &Path| {
            let mut machine = prepare(root);
            machine.set_up();
            machine
        };
        at_every_point(
            set_up,
            |machine| machine.update(true, N1),
            |machine, point| {
                machine.restart();
                machine
                    .resume()
                    .unwrap_or_else(|why| panic!("{kind}, point {point}: {why}"));
                let version = machine.record().installed.version;
                assert_starts(machine, &version);
                let kept: &[&str] = if version == N { &[N] } else { &[N, N1] };
                machine.assert_installed(&version, kept);
            },
        );
    }
}

#[test]
fn c4_an_unfinished_operation_starts_neither_service_nor_app() {
    for (_, prepare) in KINDS {
        let root = tempfile::tempdir().unwrap();
        let mut machine = prepare(root.path());
        machine.set_up();
        let good = fs::read_to_string(machine.layout.record()).unwrap();
        let repair = good.replace("\"stable\"", "\"repair\"");
        for bad in ["", repair.as_str()] {
            fs::write(machine.layout.record(), bad).unwrap();
            for name in &machine.programs {
                let (part, file) = split(name);
                program(&machine.layout, part, file).unwrap_err();
                hand_over(&machine.layout, &machine.old_program(name)).unwrap_err();
            }
        }
        // A guard refuses without a record; a program that nobody set up goes on.
        fs::remove_file(machine.layout.record()).unwrap();
        let (part, file) = split(&machine.programs[0]);
        program(&machine.layout, part, file).unwrap_err();
    }
}

/// At every moment some version is whole: the old one, or the copy.
fn assert_a_whole_version_is_left(machine: &Machine, at: &str) {
    let copy = || {
        let record = Record::read(&machine.layout).ok()??;
        machine.whole_generation(&record.installed.id)
    };
    assert!(
        machine.whole_old().is_some() || copy().is_some(),
        "{at}: no whole version is left"
    );
}

/// The copy of N runs, the record says so, and nothing was deleted.
fn assert_fallen_back(machine: &Machine, at: &str) {
    assert_eq!(machine.record().state, State::Fallback, "{at}");
    assert_eq!(machine.running.as_deref(), Some(N), "{at}");
    assert!(machine.open && machine.guarded, "{at}");
    assert_eq!(machine.whole_generation(N).as_deref(), Some(N), "{at}");
    assert_starts(machine, N);
}

/// Power fails at every step of the set-up. An old updater that ran at that moment, or is started
/// before the recovery, may have written some files or all of them.
#[test]
fn c5_a_set_up_that_loses_power_anywhere_leaves_one_version() {
    for (kind, prepare) in KINDS {
        for written in [0, 1, usize::MAX] {
            let points = at_every_point(
                prepare,
                |machine| machine.adopt(true),
                |machine, point| {
                    let wrote = written > 0 && machine.old_updater(N1, written).is_ok();
                    let old = machine.old_versions();
                    let whole = machine.whole_old();
                    machine.restart();
                    // What is at the old paths runs, guarded or not, if it can start at all.
                    assert_eq!(machine.running, whole, "{kind} {point}");
                    let copied = machine.whole_generation(N).is_some()
                        && machine.layout.generation(N).join("manifest.json").exists();
                    // Written before the seal, so there is a point with the one and without the other.
                    let named = Record::read(&machine.layout)
                        .is_ok_and(|record| record.is_some_and(|it| it.copy == FirstCopy::Sealed));
                    assert!(named || !copied, "{kind} {point}");
                    machine.alerts.clear();
                    let mut outcome = machine.resume();
                    if matches!(outcome, Ok(Outcome::Kept(_))) && whole.is_some() {
                        // The paths were not closed yet, so a writer could have been at work since the
                        // restart: the copy stays for one more, also if nothing has changed.
                        assert!(named, "{kind} {point}");
                        assert_eq!(machine.whole_generation(N).as_deref(), Some(N));
                        assert_eq!(machine.running, whole, "{kind} {point}");
                        machine.restart();
                        outcome = machine.resume();
                    }
                    // Only the last write of the record leads to a set-up, and never with files that
                    // changed after they were copied.
                    if outcome == Ok(Outcome::Adopted) {
                        assert!(!wrote, "{kind} {point}");
                        machine.assert_installed(N, &[N]);
                        assert_starts(machine, N);
                        machine.old_updater(N1, 1).unwrap_err();
                    } else if whole.is_none() && copied {
                        // Half of the old version was replaced, so only the copy is whole.
                        assert!(matches!(outcome, Ok(Outcome::Kept(_))), "{kind} {point}");
                        assert_fallen_back(machine, &format!("{kind} {point}"));
                        assert_eq!(machine.alerts.len(), 1, "{:?}", machine.alerts);
                    } else if whole.is_none() && named {
                        // The power went just before the seal. The copy cannot be started, but it is
                        // whole, so it stays with an alert.
                        assert!(matches!(outcome, Ok(Outcome::Kept(_))), "{kind} {point}");
                        assert_eq!(machine.whole_generation(N).as_deref(), Some(N));
                        assert_eq!(machine.record().state, State::Kept);
                        assert_eq!(machine.alerts.len(), 1, "{:?}", machine.alerts);
                    } else {
                        // Either it is undone, or the crash was before the first record.
                        let first = outcome
                            .as_ref()
                            .is_err_and(|why| why.contains("not set up"));
                        assert!(first || matches!(outcome, Ok(Outcome::Returned(_))));
                        assert_untouched(machine);
                    }
                    assert_eq!(machine.old_versions(), old, "an old path was written");
                },
            );
            assert!(points > 8, "only {points} points");
        }
    }
}

#[test]
fn c5_a_recovery_that_loses_power_anywhere_is_finished_by_the_next_one() {
    for changed in [0, 1, usize::MAX] {
        for (kind, prepare) in KINDS {
            let prepared = |root: &Path| {
                let mut machine = prepare(root);
                assert_eq!(machine.adopt(true), Ok(Outcome::Restart));
                if changed > 0 {
                    // A writer that was already running is not stopped by a closed path.
                    machine.closed = false;
                    machine.old_updater(N1, changed).unwrap();
                    machine.closed = true;
                }
                machine.restart();
                machine
            };
            let points = at_every_point(prepared, Machine::resume, |machine, point| {
                let at = format!("{kind}, {changed} changed, point {point}");
                assert_a_whole_version_is_left(machine, &at);
                machine.restart();
                assert!(changed == 1 || machine.running.is_some(), "{at}");
                let _ = machine.resume();
                assert_a_whole_version_is_left(machine, &at);
                match changed {
                    0 => machine.assert_installed(N, &[N]),
                    1 => assert_fallen_back(machine, &at),
                    _ => {
                        assert_untouched(machine);
                        assert_eq!(machine.running.as_deref(), Some(N1), "{at}");
                    }
                }
                assert_eq!(machine.old_versions()[0] == N1, changed > 0, "{at}");
            });
            assert!(points > 1, "only {points} points");
        }
    }
}

#[test]
fn c5_nothing_counts_before_the_restart() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = mac_node(root.path());
    assert_eq!(machine.adopt(true), Ok(Outcome::Restart));
    let before = machine.files();
    assert_eq!(machine.resume(), Ok(Outcome::Restart));
    for refused in [
        machine.update(true, N1),
        machine.rollback(),
        machine.adopt(true),
    ] {
        refused.unwrap_err();
    }
    assert_eq!(machine.files(), before);
    assert_eq!(machine.record().state, State::Adopting);
    assert_starts(&machine, N);
}

/// Prepared, restarted, and an old updater that the restart ended has replaced `files` files.
fn interrupted_by_an_old_updater(root: &Path, files: usize) -> Machine {
    let mut machine = mac_node(root);
    assert_eq!(machine.adopt(true), Ok(Outcome::Restart));
    machine.closed = false;
    machine.old_updater(N1, files).unwrap();
    machine.closed = true;
    machine.restart();
    machine
}

/// R1: the launcher of the old version was replaced and its runtime was not. The copy is the only whole
/// version, so it is started and stays.
#[test]
fn r1_a_half_replaced_old_version_never_costs_the_only_whole_one() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = interrupted_by_an_old_updater(root.path(), 1);
    assert_eq!(machine.running, None, "a mixture does not start");
    let Ok(Outcome::Kept(why)) = machine.resume() else {
        panic!("the copy was not kept")
    };
    assert!(why.contains("was changed by another program"), "{why}");
    assert!(why.contains("did not start"), "{why}");
    assert_eq!(machine.alerts, [why]);
    assert_fallen_back(&machine, "first");

    // The same at every later start, and the mixture is not started again.
    for _ in 0..2 {
        machine.restart();
        assert_eq!(machine.running.as_deref(), Some(N));
        machine.log.clear();
        machine.alerts.clear();
        assert!(matches!(machine.resume(), Ok(Outcome::Kept(_))));
        assert_eq!(
            (machine.log.join(","), machine.alerts.len()),
            ("open".into(), 1)
        );
        assert_fallen_back(&machine, "later");
    }
    for refused in [machine.update(true, N1), machine.rollback()] {
        assert!(refused.unwrap_err().contains("runs in their place"));
    }

    // Repaired: while the machine runs nothing is tried; after a restart the old version has to start
    // and answer, and only then the copy goes.
    machine.closed = false;
    machine.old_updater(N1, usize::MAX).unwrap();
    machine.closed = true;
    assert!(matches!(machine.resume(), Ok(Outcome::Kept(_))));
    assert_fallen_back(&machine, "repaired");
    machine.restart();
    machine.job = Some("a job is running".into());
    assert!(matches!(machine.resume(), Ok(Outcome::Kept(_))));
    assert_fallen_back(&machine, "busy");
    machine.job = None;
    assert!(matches!(machine.resume(), Ok(Outcome::Returned(_))));
    assert_eq!(machine.running.as_deref(), Some(N1));
    assert_untouched(&machine);
}

/// R1: all files were replaced, but that version does not answer.
#[test]
fn r1_the_copy_goes_only_after_the_old_paths_have_answered() {
    for sick in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let mut machine = interrupted_by_an_old_updater(root.path(), usize::MAX);
        if sick {
            machine.sick.insert(N1.into());
        }
        let outcome = machine.resume();
        if sick {
            assert!(matches!(outcome, Ok(Outcome::Kept(_))), "{outcome:?}");
            assert_eq!(machine.log[..3], ["hold", "stop", "start old 0.9.13"]);
            assert_fallen_back(&machine, "sick");
        } else {
            assert!(matches!(outcome, Ok(Outcome::Returned(_))), "{outcome:?}");
            assert_untouched(&machine);
            assert_eq!(machine.running.as_deref(), Some(N1));
        }
    }
}

/// R1: neither starts. Nothing is deleted, and the alert says so.
#[test]
fn r1_without_a_version_that_starts_nothing_is_deleted() {
    for damaged in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let mut machine = interrupted_by_an_old_updater(root.path(), 1);
        if damaged {
            fs::write(machine.layout.generation(N).join("added"), "").unwrap();
        } else {
            machine.sick.insert(N.into());
        }
        assert!(matches!(machine.resume(), Ok(Outcome::Kept(_))));
        assert!(
            machine.alerts[0].contains("Nothing was deleted"),
            "{:?}",
            machine.alerts
        );
        assert_eq!(machine.whole_generation(N).as_deref(), Some(N));
        // What was in the way is gone: the next start finds the copy.
        let _ = fs::remove_file(machine.layout.generation(N).join("added"));
        machine.sick.clear();
        machine.restart();
        assert!(matches!(machine.resume(), Ok(Outcome::Kept(_))));
        assert_fallen_back(&machine, "next start");
    }
}

/// R1: the paths were open after the restart, so a writer may have been at work since. The version there
/// runs, but the copy stays until it has started once more behind closed paths.
#[test]
fn r1_a_start_behind_open_paths_proves_nothing() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = interrupted_by_an_old_updater(root.path(), usize::MAX);
    machine.closed = false;
    for _ in 0..2 {
        assert!(matches!(machine.resume(), Ok(Outcome::Kept(_))));
        assert_eq!(machine.record().state, State::Kept);
        assert_eq!(machine.running.as_deref(), Some(N1));
        assert!(machine.closed);
        assert_eq!(machine.whole_generation(N).as_deref(), Some(N));
    }
    assert!(
        machine
            .update(true, N1)
            .unwrap_err()
            .contains("restart this machine")
    );
    machine.restart();
    assert!(matches!(machine.resume(), Ok(Outcome::Returned(_))));
    assert_untouched(&machine);
}

/// R1: the set-up fails before the restart, while an old updater is at work. What runs was started
/// before it, so nothing is tried or deleted until the restart.
#[test]
fn r1_a_set_up_that_fails_beside_a_writer_keeps_the_copy_until_the_restart() {
    for files in [1, usize::MAX] {
        let root = tempfile::tempdir().unwrap();
        let mut machine = mac_node(root.path());
        machine.meanwhile = Some((State::Adopting, |machine| {
            // Once the record names the finished copy.
            if !machine.record().installed.manifest.is_empty() {
                let files = if machine.root.join("all").exists() {
                    usize::MAX
                } else {
                    1
                };
                machine.old_updater(N1, files).unwrap();
            }
        }));
        if files > 1 {
            fs::write(root.path().join("all"), "").unwrap();
        }
        machine.fence = Err("this file system cannot be closed".into());
        let why = machine.adopt(true).unwrap_err();
        assert!(
            why.contains("cannot be closed") && why.contains("restart"),
            "{why}"
        );
        assert_eq!(machine.record().state, State::Kept);
        assert!(!machine.log.iter().any(|step| step == "stop"));
        assert!(matches!(machine.resume(), Ok(Outcome::Kept(_))));
        assert_eq!(machine.whole_generation(N).as_deref(), Some(N));
        machine.fence = Ok(());
        machine.closed = true;
        machine.restart();
        let outcome = machine.resume();
        if files == 1 {
            assert_fallen_back(&machine, "half");
        } else {
            assert!(matches!(outcome, Ok(Outcome::Returned(_))), "{outcome:?}");
            assert_untouched(&machine);
        }
    }
}

/// R1: an undo was cut off before it deleted anything, and then the old paths were changed. What allowed
/// the undo is no longer true, so it is decided again.
#[test]
fn r1_an_undo_that_was_cut_off_looks_at_the_old_paths_again() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = interrupted_by_an_old_updater(root.path(), 1);
    let mut record = machine.record();
    record.state = State::Leaving;
    let record = serde_json::to_vec(&record).unwrap();
    fs::write(machine.layout.record(), record).unwrap();
    assert!(matches!(machine.resume(), Ok(Outcome::Kept(_))));
    assert_fallen_back(&machine, "half");
}

/// Damage a file or folder of the copy without losing a byte of it. Returns what repairs it.
type Damage = (&'static str, fn(&Path) -> Box<dyn Fn()>);

fn moved_aside(path: &Path) -> Box<dyn Fn()> {
    // Beside the generations, so not in the copy.
    let folder = path.ancestors().find(|folder| folder.ends_with(N));
    let aside = folder.unwrap().with_file_name("aside");
    fs::rename(path, &aside).unwrap();
    let path = path.to_path_buf();
    Box::new(move || fs::rename(&aside, &path).unwrap())
}

fn added_beside(path: &Path) -> Box<dyn Fn()> {
    let added = path.with_file_name("added");
    fs::write(&added, "").unwrap();
    Box::new(move || fs::remove_file(&added).unwrap())
}

fn changed(path: &Path) -> Box<dyn Fn()> {
    let bytes = fs::read(path).unwrap();
    fs::write(path, "other").unwrap();
    let path = path.to_path_buf();
    Box::new(move || fs::write(&path, &bytes).unwrap())
}

#[cfg(unix)]
fn unreadable(path: &Path) -> Box<dyn Fn()> {
    use std::os::unix::fs::PermissionsExt;
    let before = fs::metadata(path).unwrap().permissions();
    fs::set_permissions(path, fs::Permissions::from_mode(0o0)).unwrap();
    let path = path.to_path_buf();
    Box::new(move || fs::set_permissions(&path, before.clone()).unwrap())
}

const DAMAGES: &[Damage] = &[
    ("missing", moved_aside),
    ("added", added_beside),
    ("changed", changed),
    #[cfg(unix)]
    ("unreadable", unreadable),
];

/// R1: the old paths hold a mixture, and at the same time something is wrong with the copy. Whatever it
/// is and wherever the set-up or its undo was cut off, that is no leave to delete the copy, and it starts
/// as soon as it is repaired.
#[test]
fn r1_no_state_of_the_files_gives_a_sealed_copy_up() {
    type CutOff = (&'static str, fn(&mut Record));
    let cut_off: [CutOff; 3] = [
        ("undo", |record| record.state = State::Leaving),
        ("kept", |record| record.state = State::Kept),
        ("sealed, and the record did not get its hash", |record| {
            record.prepared = false;
            record.installed.manifest.clear();
        }),
    ];
    for (when, cut) in cut_off {
        for file in ["client/ragon", "manifest.json", ""] {
            for (what, damage) in DAMAGES {
                if file.is_empty() && *what == "changed" {
                    continue;
                }
                let at = format!("{when}: '{file}' {what}");
                let root = tempfile::tempdir().unwrap();
                let mut machine = interrupted_by_an_old_updater(root.path(), 1);
                let mut record = machine.record();
                cut(&mut record);
                let record = serde_json::to_vec(&record).unwrap();
                fs::write(machine.layout.record(), record).unwrap();
                let folder = machine.layout.generation(N);
                let repair = damage(&if file.is_empty() {
                    folder
                } else {
                    folder.join(file)
                });
                assert!(matches!(machine.resume(), Ok(Outcome::Kept(_))), "{at}");
                assert!(machine.layout.record().exists(), "{at}");
                assert!(machine.guarded && machine.closed, "{at}");
                repair();
                assert!(matches!(machine.resume(), Ok(Outcome::Kept(_))), "{at}");
                assert_fallen_back(&machine, &at);
            }
        }
    }
}

/// The marker is on the disk, so an answer of the old version was there before it. The undo goes on, also
/// with half of the copy gone and beside programs that do not start any more.
#[test]
fn r1_an_undo_that_was_allowed_to_delete_the_copy_is_finished() {
    for file in ["client/ragon", "manifest.json"] {
        for (what, damage) in DAMAGES {
            let at = format!("'{file}' {what}");
            let root = tempfile::tempdir().unwrap();
            let mut machine = interrupted_by_an_old_updater(root.path(), 1);
            let old = machine.old_versions();
            let mut record = machine.record();
            record.state = State::Leaving;
            record.copy = FirstCopy::Removing;
            let record = serde_json::to_vec(&record).unwrap();
            fs::write(machine.layout.record(), record).unwrap();
            let _ = damage(&machine.layout.generation(N).join(file));
            let outcome = machine.resume();
            assert!(matches!(outcome, Ok(Outcome::Returned(_))), "{at}");
            assert!(!machine.layout.generation(N).exists(), "{at}");
            assert!(!machine.layout.record().exists(), "{at}");
            assert!(!machine.guarded && !machine.closed, "{at}");
            assert_eq!(machine.old_versions(), old, "{at}");
        }
    }
}

/// What the two tests above start from. Wherever the power goes, a copy that the record calls unsealed has
/// no manifest, and before the record says that the copy is being deleted every file of it is there.
#[test]
fn r1_the_record_is_written_before_the_seal_and_before_the_first_deletion() {
    let set_up = at_every_point(
        mac_node,
        |machine| machine.adopt(true),
        |machine, point| {
            if let Ok(Some(record)) = Record::read(&machine.layout) {
                let sealed = machine.layout.generation(N).join("manifest.json").exists();
                assert!(record.copy == FirstCopy::Sealed || !sealed, "point {point}");
            }
        },
    );
    let seen = std::cell::RefCell::new(Vec::new());
    let undone = |root: &Path| interrupted_by_an_old_updater(root, usize::MAX);
    let undo = at_every_point(undone, Machine::resume, |machine, point| {
        let copy = machine.record().copy;
        seen.borrow_mut().push(copy);
        if copy == FirstCopy::Sealed {
            let whole = machine.whole_generation(N);
            assert_eq!(whole.as_deref(), Some(N), "point {point}");
        }
        // The old programs are replaced by half before the next start.
        machine.closed = false;
        machine.old_updater(N2, 1).unwrap();
        machine.closed = true;
        machine.restart();
        let outcome = machine.resume();
        if copy == FirstCopy::Sealed {
            assert!(matches!(outcome, Ok(Outcome::Kept(_))), "point {point}");
            assert_fallen_back(machine, &format!("point {point}"));
        } else {
            assert!(matches!(outcome, Ok(Outcome::Returned(_))), "point {point}");
            assert!(!machine.layout.record().exists(), "point {point}");
        }
    });
    assert!(set_up > 3 && undo > 3, "{set_up} and {undo} points");
    for copy in [FirstCopy::Sealed, FirstCopy::Removing] {
        assert!(seen.borrow().contains(&copy), "no point with {copy:?}");
    }
}

/// `--undo` before Ragon is removed is no way around the rule: until the old version has answered, the
/// copy may be the only whole one.
#[test]
fn r1_the_undo_of_a_person_keeps_a_copy_that_may_be_the_only_one() {
    for state in [
        State::Adopting,
        State::Kept,
        State::Fallback,
        State::Leaving,
    ] {
        let root = tempfile::tempdir().unwrap();
        let mut machine = interrupted_by_an_old_updater(root.path(), 1);
        let mut record = machine.record();
        record.state = state;
        let record = serde_json::to_vec(&record).unwrap();
        fs::write(machine.layout.record(), record).unwrap();
        let before = machine.files();
        let (code, out) = machine.cli(true, &["--undo", "--yes"], None);
        assert!(code == 1 && out.contains("Nothing was changed"), "{out}");
        assert!(machine.files() == before, "{state:?}");
        assert!(machine.guarded && machine.closed, "{state:?}");
    }
}

/// A record that does not say how far the copy is keeps it.
#[test]
fn r1_a_record_without_the_marker_keeps_the_copy() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = interrupted_by_an_old_updater(root.path(), 1);
    let record = fs::read(machine.layout.record()).unwrap();
    let mut record: serde_json::Value = serde_json::from_slice(&record).unwrap();
    // The fields beside it belong to the record that this one replaces.
    record["state"] = "leaving".into();
    assert!(record.get("copy").is_none());
    fs::write(machine.layout.record(), record.to_string()).unwrap();
    assert!(matches!(machine.resume(), Ok(Outcome::Kept(_))));
    assert_fallen_back(&machine, "no marker");
}

/// R1: an old updater has replaced the launcher and not yet the runtime when the set-up starts. No copy of
/// that is sealed, so no restart is asked for, and the updater can go on.
#[test]
fn r1_a_mixture_is_never_sealed() {
    for (kind, prepare) in KINDS {
        for files in [1, usize::MAX] {
            let root = tempfile::tempdir().unwrap();
            let mut machine = prepare(root.path());
            machine.old_updater(N1, files).unwrap();
            let before = machine.old_versions();
            let why = machine.adopt(true).unwrap_err();
            assert!(why.contains("not all of version 0.9.12"), "{kind}: {why}");
            assert!(why.contains("was not set up"), "{kind}: {why}");
            assert_eq!(machine.old_versions(), before, "{kind}");
            assert_untouched(&machine);
            machine.old_updater(N1, usize::MAX).unwrap();
            assert_eq!(machine.whole_old().as_deref(), Some(N1), "{kind}");
        }
    }
}

/// R1: the updater wrote while the copy was made. The copy counts, not a look at the old paths.
#[test]
fn r1_the_copy_is_checked_and_not_the_old_paths() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = mac_node(root.path());
    machine.old_updater(N1, 1).unwrap();
    // It puts its files back at the moment of the check.
    machine.before_check = Some(|machine| machine.old_updater(N, usize::MAX).unwrap());
    let why = machine.adopt(true).unwrap_err();
    assert!(why.contains("not all of version 0.9.12"), "{why}");
    assert_eq!(machine.whole_old().as_deref(), Some(N));
    assert_untouched(&machine);
}

/// R1: the old files are still those of the copy, but that version does not answer. So nothing is proven
/// about the copy either, and the set-up is not finished.
#[test]
fn r1_the_set_up_is_finished_only_if_the_old_version_answers() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = mac_node(root.path());
    assert_eq!(machine.adopt(true), Ok(Outcome::Restart));
    machine.sick.insert(N.into());
    machine.restart();
    let outcome = machine.resume();
    let Ok(Outcome::Kept(why)) = outcome else {
        panic!("{outcome:?}")
    };
    assert!(why.contains("Nothing was deleted"), "{why}");
    assert_eq!(machine.record().state, State::Fallback);
    assert_eq!(machine.whole_generation(N).as_deref(), Some(N));

    // The boot job may come before the services: then it starts them itself.
    let root = tempfile::tempdir().unwrap();
    let mut machine = mac_node(root.path());
    assert_eq!(machine.adopt(true), Ok(Outcome::Restart));
    machine.restart();
    machine.running = None;
    machine.open = false;
    assert_eq!(machine.resume(), Ok(Outcome::Adopted));
    assert_eq!(machine.log, ["hold", "stop", "start old 0.9.12", "open"]);
    machine.assert_installed(N, &[N]);
}

/// R1: the set-up fails, or is found with open paths after the restart, while the old files are still
/// those of the copy. An old writer replaces the launcher after that comparison and loses power before
/// the runtime.
#[test]
fn r1_a_writer_after_the_comparison_does_not_cost_the_copy() {
    for restarted in [false, true] {
        let at = format!("restarted {restarted}");
        let root = tempfile::tempdir().unwrap();
        let mut machine = mac_node(root.path());
        // Where an undo would be decided and has deleted nothing yet.
        machine.meanwhile = Some((State::Leaving, |machine| machine.surviving_writer(N1, 1)));
        if restarted {
            assert_eq!(machine.adopt(true), Ok(Outcome::Restart), "{at}");
            machine.closed = false;
            machine.restart();
            let _ = machine.resume();
        } else {
            machine.fence = Err("this file system cannot be closed".into());
            let why = machine.adopt(true).unwrap_err();
            assert!(why.contains("cannot be closed"), "{why}");
            machine.fence = Ok(());
        }
        machine.surviving_writer(N1, 1);
        assert_a_whole_version_is_left(&machine, &at);
        assert_eq!(machine.record().state, State::Kept, "{at}");
        machine.meanwhile = None;
        machine.restart();
        assert!(matches!(machine.resume(), Ok(Outcome::Kept(_))), "{at}");
        assert_fallen_back(&machine, &at);
    }
}

/// R1: the paths were open at this boot, and the program that closes them dies at any step. The next try
/// in the same boot finds them closed, but a writer from before is still there.
#[test]
fn r1_a_second_try_in_the_same_boot_deletes_nothing() {
    for changed in [0, usize::MAX] {
        let prepared = |root: &Path| {
            let mut machine = interrupted_by_an_old_updater(root, changed);
            machine.closed = false;
            machine
        };
        let points = at_every_point(prepared, Machine::resume, |machine, point| {
            let at = format!("{changed} changed, point {point}");
            for _ in 0..2 {
                let _ = machine.resume();
                assert_eq!(machine.whole_generation(N).as_deref(), Some(N), "{at}");
            }
            assert_eq!(machine.record().state, State::Kept, "{at}");
            assert!(machine.closed, "{at}");
            machine.surviving_writer(N2, 1);
            assert_a_whole_version_is_left(machine, &at);
            machine.restart();
            let _ = machine.resume();
            assert_fallen_back(machine, &at);
        });
        assert!(points > 5, "only {points} points");
    }
}

/// R1: a boot without a name may be the one in which the old writers run. It permits nothing, and it does
/// not make a later look at the same boot count as another one.
#[test]
fn r1_a_boot_without_a_name_deletes_nothing() {
    for (files, sick) in [(0, false), (usize::MAX, false), (1, false), (0, true)] {
        let at = format!("{files} files, sick {sick}");
        let root = tempfile::tempdir().unwrap();
        let mut machine = mac_node(root.path());
        assert_eq!(machine.adopt(true), Ok(Outcome::Restart), "{at}");
        let before = machine.record().boot;
        machine.surviving_writer(N1, files);
        if sick {
            machine.sick.insert(N.into());
        }
        machine.nameless = true;
        assert!(matches!(machine.resume(), Ok(Outcome::Kept(_))), "{at}");
        assert_eq!(machine.record().boot, before, "{at}");
        // The name is back, in the same boot.
        machine.nameless = false;
        machine.sick.clear();
        machine.surviving_writer(N1, usize::MAX);
        let _ = machine.resume();
        assert_eq!(machine.whole_generation(N).as_deref(), Some(N), "{at}");
        // Only the restart ends the writers.
        machine.restart();
        assert!(matches!(machine.resume(), Ok(Outcome::Returned(_))), "{at}");
        assert_untouched(&machine);
    }
}

/// R1: the copy was sealed, the record did not get its hash, and now it cannot be read as it was.
#[test]
fn r1_a_sealed_copy_that_cannot_be_read_now_is_not_taken_for_an_unfinished_one() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = mac_node(root.path());
    assert_eq!(machine.adopt(true), Ok(Outcome::Restart));
    let mut record = machine.record();
    record.prepared = false;
    record.installed.manifest.clear();
    let record = serde_json::to_vec(&record).unwrap();
    fs::write(machine.layout.record(), record).unwrap();
    let added = machine.layout.generation(N).join("added");
    fs::write(&added, "").unwrap();
    assert!(matches!(machine.resume(), Ok(Outcome::Kept(_))));
    fs::remove_file(added).unwrap();
    machine.surviving_writer(N1, 1);
    machine.restart();
    assert!(matches!(machine.resume(), Ok(Outcome::Kept(_))));
    assert_fallen_back(&machine, "readable again");
}

/// The paths cannot be closed: the copy stays for as long as that is so.
#[test]
fn c5_a_fence_that_fails_keeps_the_copy_until_it_holds() {
    for (kind, prepare) in KINDS {
        let root = tempfile::tempdir().unwrap();
        let mut machine = prepare(root.path());
        machine.fence = Err("this file system cannot be closed".into());
        let why = machine.adopt(true).unwrap_err();
        assert!(
            why.contains("cannot be closed") && why.contains("restart this machine"),
            "{kind}: {why}"
        );
        for closes in [false, true] {
            if closes {
                machine.fence = Ok(());
            }
            machine.restart();
            assert!(matches!(machine.resume(), Ok(Outcome::Kept(_))), "{kind}");
            assert_eq!(machine.running.as_deref(), Some(N), "{kind}");
            assert_eq!(machine.whole_generation(N).as_deref(), Some(N), "{kind}");
        }
        machine.restart();
        assert!(
            matches!(machine.resume(), Ok(Outcome::Returned(_))),
            "{kind}"
        );
        assert_untouched(&machine);
        assert!(machine.old_versions().iter().all(|version| version == N));
    }
}

/// Power fails at every step of a later try, which ends with the old version or with the copy.
#[test]
fn r1_a_later_try_that_loses_power_anywhere_keeps_a_whole_version() {
    for sick in [false, true] {
        let prepared = |root: &Path| {
            let mut machine = interrupted_by_an_old_updater(root, 1);
            assert!(matches!(machine.resume(), Ok(Outcome::Kept(_))));
            machine.closed = false;
            machine.old_updater(N1, usize::MAX).unwrap();
            machine.closed = true;
            if sick {
                machine.sick.insert(N1.into());
            }
            machine.restart();
            machine
        };
        let points = at_every_point(prepared, Machine::resume, |machine, point| {
            let at = format!("sick {sick}, point {point}");
            assert_a_whole_version_is_left(machine, &at);
            // The program alone may have died: the services go on, and the answer of the copy is not
            // taken for one of the old version.
            if point % 2 == 0 {
                machine.restart();
            }
            let _ = machine.resume();
            assert_a_whole_version_is_left(machine, &at);
            if sick {
                assert_fallen_back(machine, &at);
            } else {
                assert_untouched(machine);
                assert_eq!(machine.running.as_deref(), Some(N1), "{at}");
            }
        });
        assert!(points > 8, "only {points} points");
    }
}

/// Somebody opened the paths again, so a writer could have run until a moment ago.
#[test]
fn c5_old_paths_that_are_open_after_the_restart_undo_the_set_up() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = mac_node(root.path());
    assert_eq!(machine.adopt(true), Ok(Outcome::Restart));
    machine.closed = false;
    machine.restart();
    let outcome = machine.resume();
    assert!(
        matches!(&outcome, Ok(Outcome::Kept(why)) if why.contains("the old paths are open")),
        "{outcome:?}"
    );
    assert_eq!(machine.whole_generation(N).as_deref(), Some(N));
    assert_eq!(machine.running.as_deref(), Some(N));
    machine.restart();
    assert_eq!(
        machine.resume(),
        Ok(Outcome::Returned("the old paths are open".into()))
    );
    assert_untouched(&machine);
}

/// After the set-up nothing depends on the old paths, so the boot job names what is open and starts
/// everything as before.
#[test]
fn c5_old_paths_that_are_open_at_a_later_boot_are_reported() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = mac_node(root.path());
    assert_eq!(machine.adopt(true), Ok(Outcome::Restart));
    machine.restart();
    assert_eq!(machine.resume(), Ok(Outcome::Adopted));
    let set_up = machine.record();
    assert_eq!(machine.resume(), Ok(Outcome::Nothing));
    machine.closed = false;
    machine.restart();
    machine.log.clear();
    assert_eq!(machine.resume(), Err("the old paths are open".into()));
    assert_eq!(machine.log, ["open"]);
    assert_eq!(machine.record(), set_up);
    assert!(!machine.closed, "it reports, and repairs nothing");
    // The boot job has no reader, so what it found is kept until a later check finds all closed.
    let open = || ragon_update_rollback::open_paths(&machine.layout, |_| Ok(()));
    assert_eq!(open(), Some("the old paths are open".into()));
    machine.closed = true;
    machine.restart();
    assert_eq!(machine.resume(), Ok(Outcome::Nothing));
    assert_eq!(
        ragon_update_rollback::open_paths(&machine.layout, |_| Ok(())),
        None
    );
}

#[test]
fn c5_a_step_that_fails_is_undone() {
    for (kind, prepare) in KINDS {
        let failures: [Failure; 2] = [
            ("restarts on its own", |machine| {
                machine.guards = Err("the container ragon-search restarts on its own".into());
            }),
            ("Not enough room", |machine| {
                machine.free.insert(machine.root.clone(), 1 << 20);
            }),
        ];
        for (words, fail) in failures {
            let root = tempfile::tempdir().unwrap();
            let mut machine = prepare(root.path());
            fail(&mut machine);
            let why = machine.adopt(true).unwrap_err();
            assert!(why.contains(words), "{kind}: {why}");
            assert_untouched(&machine);
            assert!(machine.old_versions().iter().all(|version| version == N));
        }
    }
}

#[test]
fn c5_the_switch_turned_off_before_the_restart_undoes_the_set_up() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = windows_node(root.path());
    assert_eq!(machine.adopt(true), Ok(Outcome::Restart));
    machine.restart();
    let (code, line) = machine.cli(false, &["--resume"], None);
    assert_eq!(code, 1);
    assert!(line.contains("switch was turned off"), "{line}");
    assert_untouched(&machine);
    // The containers come after the record. One that cannot be given back is told, and the undo stands.
    assert_eq!(machine.log.iter().filter(|line| *line == "left").count(), 1);
    machine.alerts.clear();
    assert_eq!(machine.adopt(true), Ok(Outcome::Restart));
    machine.restart();
    machine.containers_left = Err("Docker says no".into());
    machine.cli(false, &["--resume"], None);
    assert!(machine.alerts.concat().contains("Docker says no"));
    assert_untouched(&machine);
}

#[test]
fn c5_an_undo_that_cannot_finish_says_so_and_is_tried_again() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = windows_node(root.path());
    assert_eq!(machine.adopt(true), Ok(Outcome::Restart));
    machine.old_updater(N2, 1).unwrap_err();
    // Power failed after the first generation was deleted, before the record was.
    let mut leaving = machine.record();
    assert_eq!(leaving.copy, FirstCopy::Sealed);
    (leaving.state, leaving.copy) = (State::Leaving, FirstCopy::Removing);
    fs::write(
        machine.layout.record(),
        serde_json::to_vec(&leaving).unwrap(),
    )
    .unwrap();
    fs::remove_dir_all(machine.layout.generation(N)).unwrap();
    machine.restart();
    assert_eq!(machine.running.as_deref(), Some(N));
    assert!(matches!(machine.resume(), Ok(Outcome::Returned(_))));
    assert_untouched(&machine);
}

/// Before Ragon is removed: afterwards the uninstallers of every version work, because nothing is closed
/// and nothing starts from the kept versions.
#[test]
fn the_undo_takes_everything_back_and_can_be_repeated() {
    for (kind, prepare) in KINDS {
        let root = tempfile::tempdir().unwrap();
        let mut machine = prepare(root.path());
        machine.set_up();
        machine.update(true, N1).unwrap();
        let before = machine.files();
        for (answer, words) in [(None, "no terminal"), (Some("n\n"), "Nothing was changed")] {
            let (code, out) = machine.cli(true, &["--undo"], answer);
            assert!(code == 1 && out.contains(words), "{kind}: {out}");
        }
        assert!(machine.files() == before && machine.closed && machine.guarded);
        let answer = machine.layout.state.join("rollback-answer.json");
        fs::write(&answer, "{}").unwrap();
        // The switch may be off by now.
        let (code, out) = machine.cli(false, &["--undo", "--yes"], None);
        assert!(
            code == 0 && out.contains("no longer set up"),
            "{kind}: {out}"
        );
        assert_untouched(&machine);
        for kept in [
            &machine.layout.generation(N1),
            &machine.layout.state.join("saved"),
            &answer,
        ] {
            assert!(!kept.exists(), "{kind}: {}", kept.display());
        }
        assert!(machine.old_versions().iter().all(|version| version == N));
        machine.old_updater(N2, 1).unwrap();
        let (code, out) = machine.cli(true, &["--undo", "--yes"], None);
        assert_eq!((code, out), (1, format!("{NOT_SET_UP}\n")), "{kind}");
    }
}

/// An update that was cut off leaves its copy of the installed version behind: hard links that would
/// keep every program of it on the disk.
#[test]
#[ignore = "bug #6797"]
fn the_undo_removes_what_a_cut_off_update_left_behind() {
    for (kind, prepare) in KINDS {
        let root = tempfile::tempdir().unwrap();
        let mut machine = prepare(root.path());
        machine.set_up();
        let layout = machine.layout.clone();
        // Dropped without `discard`, as when the process ends: only its locks go.
        let folder = Engine {
            layout: &layout,
            host: &mut machine,
            enabled: true,
        }
        .stage_update()
        .unwrap()
        .folder;
        assert!(
            fs::read_dir(&folder).unwrap().next().is_some(),
            "{kind}: nothing staged"
        );
        let (code, out) = machine.cli(true, &["--undo", "--yes"], None);
        assert!(code == 0, "{kind}: {out}");
        assert!(!folder.exists(), "{kind}: {}", folder.display());
    }
}

#[test]
fn an_undo_waits_for_an_unfinished_operation() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = mac_node(root.path());
    machine.set_up();
    let mut unfinished = machine.record();
    unfinished.state = State::Held;
    unfinished.operation = Some(Operation::Update);
    unfinished.target = Some(unfinished.installed.clone());
    let held = serde_json::to_string(&unfinished).unwrap();
    fs::write(machine.layout.record(), &held).unwrap();
    let (code, out) = machine.cli(true, &["--undo", "--yes"], None);
    assert!(code == 1 && out.contains("unfinished"), "{out}");
    assert_eq!(fs::read_to_string(machine.layout.record()).unwrap(), held);
}

#[test]
fn an_undo_that_loses_power_anywhere_is_finished_by_the_boot_job() {
    let prepared = |root: &Path| {
        let mut machine = mac_node(root);
        machine.set_up();
        machine.update(true, N1).unwrap();
        machine
    };
    let points = at_every_point(
        prepared,
        |machine| match machine.cli(true, &["--undo", "--yes"], None) {
            (0, _) => Ok(Outcome::Nothing),
            (_, out) => panic!("{out}"),
        },
        |machine, point| {
            machine.restart();
            match machine.resume() {
                // The power went before the first write of the record, which is after the one of the file
                // beside it: nothing was undone.
                Ok(Outcome::Nothing) => {
                    assert!(point <= 2, "{point}");
                    assert!(machine.guarded && machine.closed);
                }
                outcome => {
                    let last = outcome
                        .as_ref()
                        .is_err_and(|why| why.contains("not set up"));
                    assert!(last || matches!(outcome, Ok(Outcome::Returned(_))));
                    assert_untouched(machine);
                    assert!(!machine.layout.generation(N1).exists());
                }
            }
        },
    );
    assert!(points > 4, "only {points} points");
}

#[test]
fn a_client_only_install_keeps_its_versions_apart_from_other_users() {
    let root = tempfile::tempdir().unwrap();
    let user = mac_client(root.path());
    assert!(user.layout.generations.ends_with("generations/501"));
    assert!(user.layout.state.ends_with("state/501"));
    let node = Installed {
        user: Some("501".into()),
        node: Some(root.path().into()),
        ..Installed::default()
    };
    assert_eq!(
        Layout::unix(&Folders::mac(), &node).state,
        Path::new("/Library/Application Support/Ragon Update")
    );
}

/// No folder of update rollback, so no record and no lock.
fn untouched(machine: &Machine) -> bool {
    !machine.layout.state.exists() && !machine.layout.generations.exists()
}

#[test]
fn the_set_up_command_creates_a_record_only_when_a_person_agrees() {
    for (name, machine_at) in KINDS {
        let root = tempfile::tempdir().unwrap();
        let mut machine = machine_at(root.path());
        let before = machine.old_versions();
        let no_guards = Err("no guards in this version".to_string());
        for (enabled, can, answer, words) in [
            (false, Ok(()), Some("y\n"), "rollback is off"),
            (true, no_guards, Some("y\n"), "no guards in this version"),
            (true, Ok(()), None, "Only a person at a terminal"),
            (true, Ok(()), Some("\n"), "Nothing was changed."),
            (true, Ok(()), Some("no\n"), "Nothing was changed."),
        ] {
            machine.can_set_up = can;
            let (code, out) = machine.set_up_command(enabled, answer);
            assert_eq!(code, 1, "{name}: {out}");
            assert!(out.contains(words), "{name}: {out}");
            // Whoever is asked is told first that this is unproven; whoever is refused is not asked.
            assert_eq!(out.contains("[y/N]"), out.contains("unproven"), "{out}");
            assert!(untouched(&machine), "{name}: {words}");
        }
        assert_eq!(machine.old_versions(), before, "{name}");

        let (code, out) = machine.set_up_command(true, Some("yes\n"));
        assert_eq!(code, 0, "{name}: {out}");
        assert!(out.contains("unproven") && out.contains("#219"), "{out}");
        assert!(out.ends_with("Restart this machine to finish.\n"), "{out}");
        assert_eq!(machine.record().state, State::Adopting);
        let (code, out) = machine.set_up_command(true, Some("yes\n"));
        assert_eq!((code, out.lines().count()), (1, 1), "{out}");
        assert!(out.contains("set up already"), "{out}");

        machine.restart();
        assert_eq!(machine.resume(), Ok(Outcome::Adopted), "{name}");
    }
}

/// The undo needs the same parts as the set-up. Without them it would leave a record that stops every
/// update, so nothing may be written.
#[test]
fn a_machine_without_the_parts_of_the_set_up_gets_no_record() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = mac_node(root.path());
    machine.can_set_up = Err("no guards in this version".into());
    assert_eq!(
        machine.adopt(true).unwrap_err(),
        "no guards in this version"
    );
    assert!(untouched(&machine));
}
