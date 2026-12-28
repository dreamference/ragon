//! The program `ragon-rescue` on a test install (case B8, tracker #1252): how it finds an installation
//! without the launcher, whose switch counts, and what the set-up leaves for it.

mod administrator;
mod support;

use ragon_update_rollback::machine::{KeptBy, Machine, Place, switched_on};
use ragon_update_rollback::*;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use support::{N, N1};

fn folders(root: &Path) -> Folders {
    Folders {
        generations: root.join("generations"),
        state: root.join("state"),
    }
}

/// A client alone, of the user `user`, whose `ragon` cannot start.
fn client(root: &Path, user: &str) -> Place {
    let bin = root.join(user).join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("ragon"), "cannot start").unwrap();
    fs::write(bin.join(program()), format!("rescue of {user}")).unwrap();
    let config = root.join(user).join(".config/dreamference/config.toml");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, "[features]\nupdate_rollback = true\n").unwrap();
    let installed = Installed {
        client: Some(bin),
        user: Some(user.into()),
        ..Installed::default()
    };
    Place::new(installed, Some(config))
}

fn program() -> String {
    format!("ragon-rescue{}", std::env::consts::EXE_SUFFIX)
}

fn anybody(_: &Path) -> Result<()> {
    Ok(())
}

/// What the set-up does for `ragon-rescue`, and then a record of both versions.
fn set_up(root: &Path, place: &Place, state: State) -> Layout {
    let folders = folders(root);
    let layout = Layout {
        reserve_bytes: 0,
        ..place.layout(&folders)
    };
    // What an update saves of the files that belong to no version; here there were none.
    let saved = layout.state.join("saved").join(N);
    fs::create_dir_all(&saved).unwrap();
    fs::write(saved.join("index.json"), "[]").unwrap();
    fs::create_dir_all(&layout.generations).unwrap();
    let mut machine = Machine {
        trusted: anybody,
        ..Machine::new(&folders, place)
    };
    machine.prepare_rescue(&layout).unwrap();
    let kept = |version: &str| {
        let source = root.join("unpacked").join(version);
        fs::create_dir_all(source.join("client")).unwrap();
        fs::write(source.join("client/ragon"), version).unwrap();
        build(
            &layout,
            version,
            version,
            &source,
            &Launch::default(),
            &BTreeMap::new(),
        )
        .unwrap()
    };
    let record = Record {
        format: FORMAT,
        state,
        installed: kept(N1),
        previous: Some(kept(N)),
        activated: 0,
        since: None,
        operation: None,
        target: None,
        operation_id: String::new(),
        asked_by: "test".into(),
        was_healthy: true,
        returning: false,
        retries: 0,
        result: String::new(),
        leftovers: Vec::new(),
        boot: None,
        copy: FirstCopy::Sealed,
        prepared: false,
        tried: None,
        watchdog: None,
    };
    atomic_write(&layout.record(), &serde_json::to_vec(&record).unwrap()).unwrap();
    layout
}

fn ask(root: &Path, trusted: fn(&Path) -> Result<()>, args: &[&str]) -> (i32, String) {
    let mut out = Vec::new();
    let mut io = cli::Io {
        input: &mut std::io::empty(),
        out: &mut out,
        terminal: false,
    };
    let code = rescue::run_in(&folders(root), trusted, args, &mut io);
    (code, String::from_utf8(out).unwrap())
}

#[test]
fn the_set_up_leaves_the_program_at_one_path_and_says_where_the_installation_is() {
    if !administrator::can_run(is_administrator()) {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let place = client(root.path(), "501");
    let layout = set_up(root.path(), &place, State::Stable);
    let fixed = folders(root.path()).rescue();
    assert_eq!(fs::read_to_string(&fixed).unwrap(), "rescue of 501");
    assert!(
        !fixed.starts_with(&layout.generations),
        "outside every generation"
    );
    assert_eq!(Place::read(&layout.state).unwrap(), place);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&fixed).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }
}

/// What `ragon-containers.service` runs. This installation has no node, so no container is looked at.
#[cfg(target_os = "linux")]
#[test]
fn the_containers_are_started_only_by_files_that_no_user_can_write() {
    let root = tempfile::tempdir().unwrap();
    let place = client(root.path(), "501");
    let layout = set_up(root.path(), &place, State::Stable);
    fn nobody(path: &Path) -> Result<()> {
        Err(format!("{} is open", path.display()))
    }
    let run = |trusted| ask(root.path(), trusted, &["--containers"]);
    // Without the policies of before there is nothing to do.
    assert_eq!(run(nobody), (0, String::new()));
    fs::write(layout.state.join("containers.json"), "{}").unwrap();
    // The folder comes first, because a lock is made in it.
    let (code, said) = run(nobody);
    let state = layout.state.display();
    assert_eq!((code, said), (1, format!("{state} is open\n")));
    assert!(!layout.state.join("containers.lock").exists());
    assert_eq!(run(anybody), (0, String::new()));
    // An undo takes the record and not the place, which the service needs once more.
    fs::remove_file(layout.record()).unwrap();
    assert_eq!(run(anybody), (0, String::new()));
    fs::remove_file(layout.state.join("place.json")).unwrap();
    let (code, said) = run(anybody);
    assert!(code == 1 && said.contains("place.json"), "{said}");
}

/// Tracker #1867. The program at the fixed path guards every start, so it has to read what the installed
/// version writes: an update brings its own.
#[cfg(unix)]
#[test]
fn an_update_puts_its_own_program_at_the_fixed_path() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let place = client(root.path(), "501");
    let layout = Layout {
        // Linux reserves no empty file.
        reserve_bytes: 1,
        ..set_up(root.path(), &place, State::Stable)
    };
    let folders = folders(root.path());
    let fixed = || fs::read_to_string(folders.rescue()).unwrap();
    let daemons = root.path().join("daemons");
    fs::create_dir_all(&daemons).unwrap();
    let machine = || Machine {
        trusted: anybody,
        // No service is defined there.
        entries: vec![daemons.clone()],
        tool: |_| Ok(String::new()),
        patience: std::time::Duration::from_millis(200),
        ..Machine::new(&folders, &place)
    };
    machine().guard_starts(true).unwrap();
    let update = |version: &str, starts: bool, brings: bool| {
        let source = root.path().join("new").join(version);
        fs::create_dir_all(source.join("client")).unwrap();
        let ragon = source.join("client/ragon");
        let code = i32::from(!starts);
        fs::write(&ragon, format!("#!/bin/sh\nexit {code}\n")).unwrap();
        fs::set_permissions(&ragon, fs::Permissions::from_mode(0o755)).unwrap();
        if brings {
            let rescue = source.join("client").join(program());
            fs::write(rescue, format!("rescue of {version}")).unwrap();
        }
        let mut engine = Engine {
            layout: &layout,
            host: &mut machine(),
            enabled: true,
        };
        engine.update(&Update {
            id: version,
            version,
            source: &source,
            launch: Launch::default(),
            stores: known_stores(),
            changes: Vec::new(),
            asked_by: "test",
        })
    };
    assert_eq!(fixed(), "rescue of 501");
    assert_eq!(update("0.9.14", true, true), Ok(Outcome::Done));
    assert_eq!(fixed(), "rescue of 0.9.14");
    assert_eq!(
        fs::metadata(folders.rescue()).unwrap().permissions().mode() & 0o777,
        0o755
    );
    // A version that does not start is taken back. The newer program reads the older records, so it stays.
    let done = update("0.9.15", false, true);
    assert!(matches!(done, Ok(Outcome::Returned(_))), "{done:?}");
    assert_eq!(fixed(), "rescue of 0.9.15");
    // A version without the program would leave its records to one that may not read them.
    let done = update("0.9.16", true, false);
    assert!(
        matches!(&done, Ok(Outcome::Returned(why)) if why.contains(&program())),
        "{done:?}"
    );
    assert_eq!(fixed(), "rescue of 0.9.15");
    let record = Record::read(&layout).unwrap().unwrap();
    assert_eq!(
        (record.state, &*record.installed.version),
        (State::Stable, "0.9.14")
    );
}

#[test]
fn a_program_of_a_generation_finds_its_installation() {
    if !administrator::can_run(is_administrator()) {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let place = client(root.path(), "501");
    let layout = set_up(root.path(), &place, State::Stable);
    let folders = folders(root.path());
    let own = layout.generation(N1).join("client/ragon");
    let kept_by = |own: &Path| Place::of_generation(&folders, own, anybody).unwrap();
    assert_eq!(kept_by(&own), KeptBy::Installation(place));
    // It is the installed version, so it starts nothing else; the program at the old path does.
    assert_eq!(hand_over(&layout, &own).unwrap(), None);
    let old = root.path().join("501/bin/ragon");
    assert_eq!(hand_over(&layout, &old).unwrap(), Some(own));
    let other = root.path().join("generations/502/x/client/ragon");
    assert_eq!(kept_by(&other), KeptBy::Nobody);
}

/// Tracker #3868: the kept `ragon` of a Windows node lies one folder deeper.
#[test]
fn a_kept_program_of_a_node_finds_its_installation() {
    if !administrator::can_run(is_administrator()) {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let mut place = client(root.path(), "501");
    let node = root.path().join("node");
    fs::create_dir_all(&node).unwrap();
    place.installed.node = Some(node);
    let layout = set_up(root.path(), &place, State::Stable);
    let folders = folders(root.path());
    let kept_by = |own: &Path| Place::of_generation(&folders, own, anybody).unwrap();
    for program in ["client/ragon", "node/bin/ragon"] {
        let own = layout.generation(N1).join(program);
        assert_eq!(
            kept_by(&own),
            KeptBy::Installation(place.clone()),
            "{program}"
        );
        assert_eq!(hand_over(&layout, &own).unwrap(), None, "{program}");
    }
    // Neither another folder of that depth nor a client of its own is taken for this node's.
    for program in ["0.9.11/other/bin/ragon", "502/0.9.11/client/ragon"] {
        let own = layout.generations.join(program);
        assert_eq!(kept_by(&own), KeptBy::Nobody, "{program}");
    }
}

/// Tracker #2664: on Windows a user can make a folder beside the installation's own.
#[test]
fn a_program_of_a_generation_reads_only_the_place_of_its_own_installation() {
    if !administrator::can_run(is_administrator()) {
        return;
    }
    fn own_only(path: &Path) -> Result<()> {
        if path.to_string_lossy().contains("000_other") {
            return Err(format!("a user can write {}", path.display()));
        }
        Ok(())
    }
    let root = tempfile::tempdir().unwrap();
    let place = client(root.path(), "501");
    let layout = set_up(root.path(), &place, State::Stable);
    let folders = folders(root.path());
    let own = layout.generation(N1).join("client/ragon");
    let mut spoofed = client(root.path(), "000_other");
    spoofed.installed.user = Some("501".into());
    let spoofed = serde_json::to_string(&spoofed).unwrap();
    let theirs = folders.state.join("000_other");
    fs::create_dir_all(&theirs).unwrap();
    let mut wrong = Vec::new();
    for (name, text) in [("torn", "{"), ("spoofed", &spoofed)] {
        fs::write(theirs.join("place.json"), text).unwrap();
        for trusted in [own_only, anybody] {
            let found = Place::of_generation(&folders, &own, trusted);
            if found != Ok(KeptBy::Installation(place.clone())) {
                wrong.push(format!("{name}: {found:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));

    // It says of itself which installation it is, and that has to be the one whose folder it lies in.
    fs::write(
        layout.state.join("place.json"),
        spoofed.replace("501", "000_other"),
    )
    .unwrap();
    let found = Place::of_generation(&folders, &own, anybody).unwrap();
    assert_eq!(found, KeptBy::Nobody);
}

/// Tracker #2664: its own one counts only where no user can write it, and is not even read otherwise.
#[test]
fn the_place_of_a_generation_that_a_user_wrote_is_not_read() {
    if !administrator::can_run(is_administrator()) {
        return;
    }
    fn refuse(path: &Path, name: &str) -> Result<()> {
        if path.ends_with(name) {
            return Err(format!("a user can write {name}"));
        }
        Ok(())
    }
    type Check = fn(&Path) -> Result<()>;
    let users: [(&str, Check); 2] = [
        ("state/501", |path| refuse(path, "state/501")),
        ("place.json", |path| refuse(path, "place.json")),
    ];
    let root = tempfile::tempdir().unwrap();
    let layout = set_up(root.path(), &client(root.path(), "501"), State::Stable);
    let folders = folders(root.path());
    let own = layout.generation(N1).join("client/ragon");
    let good = fs::read_to_string(layout.state.join("place.json")).unwrap();
    let mut wrong = Vec::new();
    for (name, trusted) in users {
        for text in [good.as_str(), "{"] {
            fs::write(layout.state.join("place.json"), text).unwrap();
            let found = Place::of_generation(&folders, &own, trusted);
            if found != Ok(KeptBy::Ignored(format!("a user can write {name}"))) {
                wrong.push(format!("{name}: {found:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // In a folder of an administrator a torn one is still said.
    let torn = Place::of_generation(&folders, &own, anybody).unwrap_err();
    assert!(torn.contains("place.json"), "{torn}");
}

/// Tracker #2692: the kept programs lie in the installation's own folder below the shared one.
#[test]
fn a_kept_version_that_a_user_can_write_is_not_started() {
    if !administrator::can_run(is_administrator()) {
        return;
    }
    fn theirs(path: &Path) -> Result<()> {
        if path.ends_with("generations/501") {
            return Err("a user can write generations/501".into());
        }
        Ok(())
    }
    let folder = tempfile::tempdir().unwrap();
    let root = &folder.path().canonicalize().unwrap();
    let layout = set_up(root, &client(root, "501"), State::Stable);
    fs::create_dir_all(layout.state.join("services")).unwrap();
    fs::write(layout.state.join("services/test.lock"), "").unwrap();
    let old = root.join("501/bin/ragon");
    let mut wrong = Vec::new();
    let which = ["--which", "--", old.to_str().unwrap()];
    for args in [
        &["--resume"] as &[&str],
        &which,
        &["--start=test", "--", old.to_str().unwrap()],
    ] {
        let (code, out) = ask(root, theirs, args);
        // There it reads as not set up: see the next test.
        if cfg!(windows) && args == which {
            continue;
        }
        if code == 0 || !out.contains("a user can write generations/501") {
            wrong.push(format!("{args:?}: {code} {out}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Tracker #2692: on Windows every user may create the folders, so what one of them wrote stops no command
/// that a person starts: the program at the old path goes on itself. Elsewhere only root makes the
/// folders, and it is an error. Tracker #1867: so it is everywhere if all but the file beside the record is
/// an administrator's. Then the machine is set up, and nobody knows what to start.
#[test]
fn a_command_at_an_old_path_is_not_stopped_by_what_a_user_wrote() {
    if !administrator::can_run(is_administrator()) {
        return;
    }
    fn refuse(path: &Path, name: &str) -> Result<()> {
        if path.ends_with(name) {
            return Err(format!("a user can write {name}"));
        }
        Ok(())
    }
    type Check = fn(&Path) -> Result<()>;
    let users: [(&str, Check); 6] = [
        ("state/501", |path| refuse(path, "state/501")),
        ("record.json", |path| refuse(path, "record.json")),
        ("record-more.json", |path| refuse(path, "record-more.json")),
        ("place.json", |path| refuse(path, "place.json")),
        ("generations", |path| refuse(path, "generations")),
        ("generations/501", |path| refuse(path, "generations/501")),
    ];
    let folder = tempfile::tempdir().unwrap();
    let root = &folder.path().canonicalize().unwrap();
    let layout = set_up(root, &client(root, "501"), State::Stable);
    fs::write(layout.state.join("record-more.json"), "[]").unwrap();
    let old = root.join("501/bin/ragon");
    let old = old.to_str().unwrap();
    let mut wrong = Vec::new();
    for (name, trusted) in users {
        let (code, out) = ask(root, trusted, &["--which", "--", old]);
        let expected = if cfg!(windows) && name != "record-more.json" {
            (code, out.trim()) == (0, &serde_json::json!([old]).to_string())
        } else {
            // Only the services ask for the state folder itself.
            name == "state/501" || (code == 1 && out.contains(name))
        };
        if !expected {
            wrong.push(format!("{name}: {code} {out}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // In a folder of an administrator a torn one is still said.
    fs::write(layout.state.join("place.json"), "{").unwrap();
    let (code, out) = ask(root, anybody, &["--which", "--", old]);
    assert!(code == 1 && out.contains("place.json"), "{out}");
}

/// Tracker #2736: the state folder is closed, but a file that a user made there before stays theirs.
#[test]
fn what_a_user_wrote_into_the_state_folder_is_not_printed() {
    if !administrator::can_run(is_administrator()) {
        return;
    }
    fn theirs(path: &Path) -> Result<()> {
        if path.ends_with("open-paths") || path.ends_with("rollback-answer.json") {
            return Err(format!("a user can write {}", path.display()));
        }
        Ok(())
    }
    let root = tempfile::tempdir().unwrap();
    let layout = set_up(root.path(), &client(root.path(), "501"), State::Stable);
    fs::write(layout.open_report(), "client/ragon is open").unwrap();
    let kept = r#"{"job": "job-1", "done": true, "changed": true, "line": "all is well"}"#;
    fs::write(layout.state.join("rollback-answer.json"), kept).unwrap();
    let mut wrong = Vec::new();
    for (args, words) in [
        ("--status", "client/ragon is open"),
        ("--answer=job-1", "all is well"),
    ] {
        for (trusted, is_said) in [(anybody as fn(&Path) -> Result<()>, true), (theirs, false)] {
            let (code, out) = ask(root.path(), trusted, &[args]);
            if code != 0 || out.contains(words) != is_said {
                wrong.push(format!("{args}, trusted {is_said}: {code} {out}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

thread_local! {
    /// The undo of an installation ends before this file or folder is checked: its name, and the record.
    static UNDONE: std::cell::RefCell<Option<(&'static str, std::path::PathBuf)>> = Default::default();
}

/// As the real check does for a file that is gone.
fn undone_meanwhile(path: &Path) -> Result<()> {
    if let Some((_, record)) =
        UNDONE.with_borrow_mut(|undo| undo.take_if(|(name, _)| path.ends_with(name)))
    {
        fs::remove_file(record).unwrap();
    }
    let found = fs::symlink_metadata(path);
    found.map_or_else(
        |error| Err(format!("{}: {error}", path.display())),
        |_| Ok(()),
    )
}

/// Every command first lists the installations that have a record. One whose undo ends right after that is
/// as one that was never there.
#[test]
fn an_installation_whose_undo_ends_meanwhile_does_not_count() {
    if !administrator::can_run(is_administrator()) {
        return;
    }
    for at in ["record.json", "place.json", "generations"] {
        let folder = tempfile::tempdir().unwrap();
        let root = &folder.path().canonicalize().unwrap();
        let place = client(root, "501");
        let layout = set_up(root, &place, State::Stable);
        let undo = || UNDONE.set(Some((at, layout.record())));
        undo();
        let said = ask(root, undone_meanwhile, &["--resume"]);
        assert_eq!(said, (1, format!("{NOT_SET_UP}\n")), "{at}");
        assert!(UNDONE.take().is_none(), "{at}");

        // Another one is still finished, and nothing is said of the first.
        fs::remove_dir_all(root.join("unpacked")).unwrap();
        set_up(root, &client(root, "502"), State::Stable);
        fs::write(layout.record(), "{}").unwrap();
        undo();
        let (_, out) = ask(root, undone_meanwhile, &["--resume"]);
        assert!(
            out.contains("502") && out.lines().count() == 1,
            "{at}: {out}"
        );

        #[cfg(unix)]
        {
            fs::write(layout.record(), "{}").unwrap();
            undo();
            let old = root.join("501/bin/ragon");
            let old = old.to_str().unwrap();
            let (code, out) = ask(root, undone_meanwhile, &["--which", "--", old]);
            assert_eq!((code, out), (0, format!("[\"{old}\"]\n")), "{at}");
        }
    }
}

/// The command line that `--which` answers with.
#[cfg(unix)]
fn which(root: &Path, program: &Path) -> Vec<String> {
    let (code, out) = ask(root, anybody, &["--which", "--", program.to_str().unwrap()]);
    assert_eq!(code, 0, "{out}");
    serde_json::from_str(&out).unwrap()
}

#[cfg(unix)]
#[test]
fn a_program_at_its_old_path_asks_which_version_to_start() {
    let folder = tempfile::tempdir().unwrap();
    // A Mac's folder for temporary files is behind a link.
    let root = &folder.path().canonicalize().unwrap();
    let place = client(root, "501");
    let old = root.join("501/bin/ragon");
    // Never set up: every program goes on itself.
    assert_eq!(which(root, &old), [old.to_str().unwrap()]);

    let layout = set_up(root, &place, State::Stable);
    let new = layout.generation(N1).join("client/ragon");
    assert_eq!(which(root, &old), [new.to_str().unwrap()]);
    // A link names the program behind it.
    let link = root.join("ragon-link");
    std::os::unix::fs::symlink(&old, &link).unwrap();
    assert_eq!(which(root, &link), [new.to_str().unwrap()]);
    // The program of a version, and one that belongs to no installation.
    for own in [new.clone(), "/usr/bin/env".into()] {
        assert_eq!(which(root, &own), [own.to_str().unwrap()]);
    }

    let another = |name: &str| {
        ask(
            root,
            anybody,
            &["--which", "--", root.join(name).to_str().unwrap()],
        )
    };
    fs::write(root.join("501/bin/gone"), "of the old version only").unwrap();
    let (code, out) = another("501/bin/gone");
    assert!(code == 1 && out.contains("is missing"), "{out}");
    let (code, out) = ask(root, anybody, &["--which", "--"]);
    assert!(code == 2 && out.contains("usage"), "{out}");
    // It looks where root would look, and nowhere else.
    let (code, out) = ask(
        root,
        |_| Err("not ours".into()),
        &["--which", "--", old.to_str().unwrap()],
    );
    assert_eq!((code, out), (1, "not ours\n".into()));

    // Between two versions, and with a record nobody can read, nothing starts.
    fs::remove_dir_all(root.join("unpacked")).unwrap();
    set_up_again(&layout, State::Held);
    let (code, out) = another("501/bin/ragon");
    assert!(code == 1 && out.contains("unfinished"), "{out}");
    set_up_again(&layout, State::Adopting);
    assert_eq!(which(root, &old), [old.to_str().unwrap()]);
    fs::write(layout.record(), "torn").unwrap();
    assert_eq!(another("501/bin/ragon").0, 1);
}

/// The same installation in another state.
#[cfg(unix)]
fn set_up_again(layout: &Layout, state: State) {
    let record = Record::read(layout).unwrap().unwrap();
    let busy = state == State::Held;
    let record = Record {
        state,
        operation: busy.then_some(Operation::Rollback),
        target: record.previous.clone().filter(|_| busy),
        ..record
    };
    atomic_write(&layout.record(), &serde_json::to_vec(&record).unwrap()).unwrap();
}

#[test]
fn it_answers_for_an_installation_whose_ragon_cannot_start() {
    if !administrator::can_run(is_administrator()) {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    set_up(root.path(), &client(root.path(), "501"), State::Stable);
    let (code, out) = ask(root.path(), anybody, &["--status"]);
    let status: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!((code, &status["state"]), (0, &"stable".into()), "{out}");
    // Nothing was unfinished. Here nobody closed the old paths, and the boot job names the first one.
    let (code, out) = ask(root.path(), anybody, &["--resume"]);
    assert!(
        code == 1 && out.contains("501") && out.lines().count() == 1,
        "{out}"
    );
    // It is still seen when nobody read the output of that job.
    let (code, out) = ask(root.path(), anybody, &["--status"]);
    let status: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!((code, &status["state"]), (0, &"stable".into()), "{out}");
    assert!(
        status["open"]
            .as_str()
            .is_some_and(|open| open.contains("501")),
        "{out}"
    );
    // Both versions are whole. On a Mac and on Windows the rollback needs the boot job of the set-up;
    // tests/mac_rollback.rs and tests/windows_rollback.rs have one. On Linux this program cannot look at the
    // live services and data yet.
    let (code, out) = ask(root.path(), anybody, &["--rollback", "--yes"]);
    if cfg!(any(target_os = "macos", windows)) {
        assert!(code == 1 && out.contains("boot job"), "{out}");
    } else {
        assert_eq!((code, out), (1, format!("{}\n", machine::NOT_YET)));
    }
}

#[test]
fn it_says_which_stores_its_own_version_reads() {
    let root = tempfile::tempdir().unwrap();
    let (code, out) = ask(root.path(), anybody, &["--stores"]);
    let stores: BTreeMap<String, Vec<String>> = serde_json::from_str(&out).unwrap();
    assert_eq!((code, &stores), (0, &known_stores()));
    assert!(stores["state"].contains(&"5".into()));
}

#[test]
fn the_switch_of_the_installations_owner_counts_at_every_start() {
    if !administrator::can_run(is_administrator()) {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let place = client(root.path(), "501");
    set_up(root.path(), &place, State::Stable);
    let config = place.config.unwrap();
    fs::write(&config, "[features]\nupdate_rollback = false\n").unwrap();
    assert_eq!(
        ask(root.path(), anybody, &["--rollback", "--yes"]),
        (1, format!("{OFF}\n"))
    );
    fs::remove_file(&config).unwrap();
    assert_eq!(
        ask(root.path(), anybody, &["--rollback", "--yes"]),
        (1, format!("{OFF}\n"))
    );
}

#[test]
fn the_users_configuration_is_read_only_as_a_small_plain_file() {
    const ON: &str = "[features]\nupdate_rollback = true\n";
    let root = tempfile::tempdir().unwrap();
    let place = client(root.path(), "501");
    let config = place.config.clone().unwrap();
    assert!(place.enabled());
    fs::write(&config, format!("{ON}#{}", "x".repeat(1 << 20))).unwrap();
    assert!(!place.enabled(), "too large");
    fs::remove_file(&config).unwrap();
    fs::create_dir(&config).unwrap();
    assert!(!place.enabled(), "a folder");
    fs::remove_dir(&config).unwrap();
    // Whatever else the file says names no path and no command.
    fs::write(
        &config,
        format!("{ON}[update_rollback]\nstate = \"/elsewhere\"\n"),
    )
    .unwrap();
    assert!(place.enabled());
    assert_eq!(
        Place::new(place.installed.clone(), place.config.clone()),
        place
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let other = root.path().join("other.toml");
        fs::rename(&config, &other).unwrap();
        symlink(&other, &config).unwrap();
        assert!(!place.enabled(), "a link");
        fs::remove_file(&config).unwrap();
        let pipe = std::process::Command::new("mkfifo").arg(&config).status();
        assert!(pipe.unwrap().success());
        assert!(!place.enabled(), "a pipe");
        // A folder that became a link after the set-up.
        fs::remove_file(&config).unwrap();
        fs::rename(&other, &config).unwrap();
        let (user, moved) = (root.path().join("501"), root.path().join("moved"));
        fs::rename(&user, &moved).unwrap();
        symlink(&moved, &user).unwrap();
        assert!(!place.enabled(), "a link above");
    }
}

#[test]
fn a_boot_finishes_every_installation_and_a_person_names_one() {
    if !administrator::can_run(is_administrator()) {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    for user in ["501", "502"] {
        set_up(
            &root.path().join("m"),
            &client(&root.path().join("m"), user),
            State::Stable,
        );
        fs::remove_dir_all(root.path().join("m/unpacked")).unwrap();
    }
    let root = root.path().join("m");
    let (code, out) = ask(&root, anybody, &["--resume"]);
    // One line for each: their old paths are open.
    let lines: Vec<&str> = out.lines().collect();
    assert!(code == 1 && lines.len() == 2, "{out}");
    assert!(
        lines[0].contains("501") && lines[1].contains("502"),
        "{out}"
    );
    let (code, out) = ask(&root, anybody, &["--status"]);
    assert!(code == 2 && out.contains("--user=501 --user=502"), "{out}");
    assert_eq!(ask(&root, anybody, &["--status", "--user=502"]).0, 0);
    let (code, out) = ask(&root, anybody, &["--status", "--user=503"]);
    assert_eq!((code, out), (1, format!("{NOT_SET_UP}\n")));
}

#[test]
fn it_does_nothing_where_somebody_else_could_have_written_the_files() {
    if !administrator::can_run(is_administrator()) {
        return;
    }
    fn closed(path: &Path) -> Result<()> {
        Err(format!("{} is open", path.display()))
    }
    let root = tempfile::tempdir().unwrap();
    let place = client(root.path(), "501");
    let layout = set_up(root.path(), &place, State::Stable);
    let (code, out) = ask(root.path(), closed, &["--resume"]);
    assert!(code == 1 && out.contains("is open"), "{out}");
    // The set-up asks the same before it writes a program that root will run.
    let folders = folders(root.path());
    let program = folders.rescue();
    fs::remove_file(&program).unwrap();
    let mut machine = Machine {
        trusted: closed,
        ..Machine::new(&folders, &place)
    };
    machine.prepare_rescue(&layout).unwrap_err();
    assert!(!program.exists());
}

#[test]
fn a_record_or_a_place_that_a_user_wrote_is_not_used() {
    if !administrator::can_run(is_administrator()) {
        return;
    }
    fn record(path: &Path) -> Result<()> {
        if path.ends_with("record.json") {
            Err("not ours".into())
        } else {
            Ok(())
        }
    }
    fn place(path: &Path) -> Result<()> {
        if path.ends_with("place.json") {
            Err("not ours".into())
        } else {
            Ok(())
        }
    }
    let root = tempfile::tempdir().unwrap();
    set_up(root.path(), &client(root.path(), "501"), State::Stable);
    for trusted in [record, place] {
        assert_eq!(
            ask(root.path(), trusted, &["--resume"]),
            (1, "not ours\n".into())
        );
    }
}

#[cfg(unix)]
#[test]
fn a_folder_of_a_user_is_not_trusted() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().canonicalize().unwrap();
    let folders = folders(&folder);
    let place = client(&folder, "501");
    let layout = set_up(&folder, &place, State::Stable);
    let why = Machine::new(&folders, &place)
        .prepare_rescue(&layout)
        .unwrap_err();
    assert!(why.contains("without administrator rights"), "{why}");
}

#[test]
fn a_record_without_its_place_is_named_and_left_alone() {
    if !administrator::can_run(is_administrator()) {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let layout = set_up(root.path(), &client(root.path(), "501"), State::Stable);
    let place = layout.state.join("place.json");
    for content in [
        "not json",
        r#"{"format":2,"installed":{"client":null,"app":null,"node":null,"user":null},"config":null}"#,
    ] {
        fs::write(&place, content).unwrap();
        let (code, out) = ask(root.path(), anybody, &["--resume"]);
        assert!(code == 1 && out.contains("place.json"), "{out}");
    }
    fs::remove_file(&place).unwrap();
    let (code, out) = ask(root.path(), anybody, &["--resume"]);
    assert!(code == 1 && out.contains("place.json"), "{out}");
    assert!(layout.record().exists());
}

#[test]
fn a_machine_that_was_never_set_up_has_nothing_to_finish() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(
        ask(root.path(), anybody, &["--resume"]),
        (1, format!("{NOT_SET_UP}\n"))
    );
}

#[test]
fn only_a_true_switch_counts() {
    for config in [
        "",
        "[features]\nupdate_rollback = \"true\"\n",
        "features = 1\n",
        "[features\nupdate_rollback = true\n",
    ] {
        assert!(!switched_on(config), "{config:?}");
    }
    assert!(switched_on("[features]\nupdate_rollback = true\n"));
}

/// Tracker #3867: a folder or a file that was there before the set-up stays its owner's when the folder
/// above it is closed. This check refuses what has `theirs` in its name.
#[test]
fn the_set_up_uses_nothing_that_somebody_else_can_have_written() {
    fn theirs(path: &Path) -> Result<()> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.contains("theirs") {
            return Err(format!("a user can write {}", path.display()));
        }
        Ok(())
    }
    let mut wrong = Vec::new();
    for (name, is_folder) in [
        ("saved/theirs", true),
        ("saved/0.9.12/theirs.json", false),
        ("services/theirs.service", false),
        ("services/deep/er/theirs", true),
        ("theirs", false),
        ("theirs", true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let folders = folders(root.path());
        let place = client(root.path(), "501");
        let layout = place.layout(&folders);
        let path = layout.state.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::create_dir_all(&layout.generations).unwrap();
        if is_folder {
            fs::create_dir(&path).unwrap();
        } else {
            fs::write(&path, "theirs").unwrap();
        }
        let mut machine = Machine {
            trusted: theirs,
            ..Machine::new(&folders, &place)
        };
        let said = machine.prepare_rescue(&layout);
        let words = ["theirs", "was there before", "Nothing was changed"];
        let is_clear = said
            .as_ref()
            .is_err_and(|why| words.iter().all(|word| why.contains(word)));
        let is_as_it_was = path.exists() && !folders.rescue().exists();
        if !is_clear || !is_as_it_was || layout.state.join("place.json").exists() {
            wrong.push(format!("{name}: {said:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Tracker #3867: a link in the state folder leads out of it.
#[cfg(unix)]
#[test]
fn the_set_up_uses_no_link_in_the_state_folder() {
    let root = tempfile::tempdir().unwrap();
    let folders = folders(root.path());
    let place = client(root.path(), "501");
    let layout = place.layout(&folders);
    let other = root.path().join("other");
    fs::create_dir_all(&other).unwrap();
    for name in ["saved", "services", "reserve"] {
        fs::create_dir_all(&layout.state).unwrap();
        fs::create_dir_all(&layout.generations).unwrap();
        std::os::unix::fs::symlink(&other, layout.state.join(name)).unwrap();
        let mut machine = Machine {
            trusted: anybody,
            ..Machine::new(&folders, &place)
        };
        let why = machine.prepare_rescue(&layout).unwrap_err();
        assert!(why.contains(name) && why.contains("neither"), "{why}");
        fs::remove_dir_all(&layout.state).unwrap();
    }
}

/// The set-up gives the lock of a service to its account, and it stays after an undo: a second set-up
/// takes it, but none that others can write or that is another file as well.
#[cfg(unix)]
#[test]
fn a_second_set_up_takes_the_locks_of_the_services() {
    use std::os::unix::fs::PermissionsExt;
    fn no_lock(path: &Path) -> Result<()> {
        if path.extension().is_some_and(|end| end == "lock") {
            return Err(format!("{} is the service's", path.display()));
        }
        Ok(())
    }
    let root = tempfile::tempdir().unwrap();
    let place = client(root.path(), "501");
    let layout = set_up(root.path(), &place, State::Stable);
    let folders = folders(root.path());
    let services = layout.state.join("services");
    fs::create_dir_all(&services).unwrap();
    let lock = services.join("ragon-web.lock");
    let rights = |mode| fs::set_permissions(&lock, fs::Permissions::from_mode(mode)).unwrap();
    fs::write(&lock, "").unwrap();
    let again = || {
        Machine {
            trusted: no_lock,
            ..Machine::new(&folders, &place)
        }
        .prepare_rescue(&layout)
    };
    rights(0o600);
    again().unwrap();
    rights(0o666);
    again().unwrap_err();
    rights(0o600);
    fs::hard_link(&lock, root.path().join("another name")).unwrap();
    again().unwrap_err();
    fs::remove_file(root.path().join("another name")).unwrap();
    fs::rename(&lock, layout.state.join("elsewhere.lock")).unwrap();
    again().unwrap_err();
}

/// The folders are closed whatever the mask of the process is, and one that is there is not made again.
#[cfg(unix)]
#[test]
fn the_set_up_makes_the_folders_that_are_missing() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let folders = folders(root.path());
    let place = client(root.path(), "501");
    let layout = place.layout(&folders);
    let mut machine = Machine {
        trusted: anybody,
        ..Machine::new(&folders, &place)
    };
    machine.prepare_rescue(&layout).unwrap();
    for folder in [&folders.state, &layout.state, &layout.generations] {
        let mode = fs::metadata(folder).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755, "{}", folder.display());
    }
    machine.prepare_rescue(&layout).unwrap();
}

/// Tracker #3867: the set-up gives these files to the account of a service, so one that is another file as
/// well is refused, also when it looks like root's own. The other file stays as it is.
#[cfg(unix)]
#[test]
fn a_set_up_takes_no_file_for_a_service_that_has_another_name() {
    use std::os::unix::fs::MetadataExt;
    let names: &[&str] = if cfg!(target_os = "linux") {
        &[
            "services/ragon-web.lock",
            "containers.ask",
            "containers.stopped",
        ]
    } else {
        &["services/ragon-web.lock"]
    };
    for name in names {
        let root = tempfile::tempdir().unwrap();
        let place = client(root.path(), "501");
        let layout = set_up(root.path(), &place, State::Stable);
        let folders = folders(root.path());
        let other = root.path().join("of somebody else");
        fs::write(&other, "stays").unwrap();
        fs::create_dir_all(layout.state.join("services")).unwrap();
        fs::hard_link(&other, layout.state.join(name)).unwrap();
        let looks = || {
            let data = fs::metadata(&other).unwrap();
            let text = fs::read_to_string(&other).unwrap();
            (data.uid(), data.gid(), data.mode(), text)
        };
        let before = looks();
        let prepare = || {
            Machine {
                trusted: anybody,
                ..Machine::new(&folders, &place)
            }
            .prepare_rescue(&layout)
        };
        let why = prepare().unwrap_err();
        assert!(why.contains("Nothing was changed"), "{name}: {why}");
        assert_eq!(looks(), before, "{name}");
        fs::remove_file(&other).unwrap();
        prepare().unwrap();
    }
}
