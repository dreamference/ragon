//! R1 and the cases C1 to C5 of specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md §10: setting rollback up,
//! and the Mac and Windows layouts. The guards, the fence and the restart are stand-ins (#219 has the
//! real ones).

mod support;

use ragon_update_rollback::{
    Folders, Installed, Layout, NOT_SET_UP, Operation, Outcome, State, hand_over, program,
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
                    machine.restart();
                    // What is at the old paths runs, guarded or not: no gap without a version.
                    assert_eq!(machine.running.as_ref(), Some(&old[0]), "{kind} {point}");
                    let outcome = machine.resume();
                    // Only the last write of the record leads to a set-up, and never with files that
                    // changed after they were copied.
                    if outcome == Ok(Outcome::Adopted) {
                        assert!(!wrote, "{kind} {point}");
                        machine.assert_installed(N, &[N]);
                        assert_starts(machine, N);
                        machine.old_updater(N1, 1).unwrap_err();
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
    for changed in [false, true] {
        for (kind, prepare) in KINDS {
            let prepared = |root: &Path| {
                let mut machine = prepare(root);
                assert_eq!(machine.adopt(true), Ok(Outcome::Restart));
                if changed {
                    // A writer that was already running is not stopped by a closed path.
                    machine.closed = false;
                    machine.old_updater(N1, 1).unwrap();
                    machine.closed = true;
                }
                machine.restart();
                machine
            };
            let points = at_every_point(prepared, Machine::resume, |machine, point| {
                machine.restart();
                assert!(machine.running.is_some(), "{kind} {point}");
                let _ = machine.resume();
                if changed {
                    assert_untouched(machine);
                    assert_eq!(machine.old_versions()[0], N1);
                } else {
                    machine.assert_installed(N, &[N]);
                }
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

/// Somebody opened the paths again, so a writer could have run until a moment ago.
#[test]
fn c5_old_paths_that_are_open_after_the_restart_undo_the_set_up() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = mac_node(root.path());
    assert_eq!(machine.adopt(true), Ok(Outcome::Restart));
    machine.closed = false;
    machine.restart();
    let outcome = machine.resume();
    assert_eq!(
        outcome,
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
        let failures: [Failure; 3] = [
            ("restarts on its own", |machine| {
                machine.guards = Err("the container ragon-search restarts on its own".into());
            }),
            ("cannot be closed", |machine| {
                machine.fence = Err("this file system cannot be closed".into());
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
    let record = fs::read_to_string(machine.layout.record()).unwrap();
    let leaving = record.replace("\"adopting\"", "\"leaving\"");
    fs::write(machine.layout.record(), leaving).unwrap();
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
                // The power went before the first write: nothing was undone.
                Ok(Outcome::Nothing) => {
                    assert_eq!(point, 0);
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
