//! The guarded launchd definitions of a Mac (cases B4 and C3, tracker #1253), with real files, locks and
//! programs on a test install.
#![cfg(unix)]

use ragon_update_rollback::machine::{Machine, Place};
use ragon_update_rollback::*;
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

const NODE: &str = "ai.dreamference.ragon-node";
const SEARCH: &str = "ai.dreamference.ragon-search";
const JOB: &str = "ai.dreamference.ragon-rescue";

struct Mac {
    root: tempfile::TempDir,
    folders: Folders,
    place: Place,
}

impl Mac {
    /// A Mac node with two daemons of its own, and one of somebody else.
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap();
        for folder in [
            "node/bin",
            "client",
            "daemons",
            "agents",
            "state",
            "generations",
        ] {
            fs::create_dir_all(base.join(folder)).unwrap();
        }
        let folders = Folders {
            generations: base.join("generations"),
            state: base.join("state"),
        };
        for program in ["node/bin/ragon", "client/ragon", "client/ragon-rescue"] {
            script(&base.join(program), "old");
        }
        let installed = Installed {
            client: Some(base.join("client")),
            node: Some(base.join("node")),
            ..Installed::default()
        };
        let mac = Self {
            folders,
            place: Place::new(installed, None),
            root,
        };
        let ragon = mac.old("ragon");
        mac.define(
            NODE,
            &[
                &ragon,
                "server",
                "--log",
                "/var/log/a & b",
                &mac.old("model.json"),
            ],
        );
        mac.define(SEARCH, &[&ragon, "search"]);
        mac.define(
            "com.example.other",
            &[
                "/usr/bin/true",
                mac.base().join("node/binary").to_str().unwrap(),
            ],
        );
        mac.machine().prepare_rescue(&mac.layout()).unwrap();
        mac
    }

    fn base(&self) -> PathBuf {
        self.root.path().canonicalize().unwrap()
    }

    fn old(&self, file: &str) -> String {
        self.base()
            .join("node/bin")
            .join(file)
            .to_str()
            .unwrap()
            .into()
    }

    fn layout(&self) -> Layout {
        Layout {
            reserve_bytes: 0,
            ..Layout::unix(&self.folders, &self.place.installed)
        }
    }

    fn machine(&self) -> Machine<'_> {
        Machine {
            trusted: |_| Ok(()),
            entries: vec![self.base().join("daemons"), self.base().join("agents")],
            tool: launchctl,
            ..Machine::new(&self.folders, &self.place)
        }
    }

    fn definition(&self, label: &str) -> PathBuf {
        self.base().join("daemons").join(format!("{label}.plist"))
    }

    fn define(&self, label: &str, args: &[&str]) {
        let args: String = args
            .iter()
            .map(|arg| format!("\t\t<string>{}</string>\n", arg.replace('&', "&amp;")))
            .collect();
        let text = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n<dict>\n\t<key>Label</key>\n\t<string>{label}</string>\n\t<key>ProgramArguments</key>\n\t<array>\n{args}\t</array>\n\t<key>RunAtLoad</key>\n\t<true/>\n</dict>\n</plist>\n"
        );
        fs::write(self.definition(label), text).unwrap();
    }

    fn definitions(&self) -> BTreeMap<PathBuf, String> {
        let items = fs::read_dir(self.base().join("daemons")).unwrap();
        let paths = items.map(|item| item.unwrap().path());
        paths
            .map(|path| (path.clone(), fs::read_to_string(path).unwrap()))
            .collect()
    }

    fn record(&self, state: State) {
        let layout = self.layout();
        let program = layout.generation("0.9.13").join("node/ragon");
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        script(&program, "new");
        let record = Record {
            format: FORMAT,
            state,
            installed: Generation {
                id: "0.9.13".into(),
                version: "0.9.13".into(),
                manifest: String::new(),
            },
            previous: None,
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
    }

    /// What launchd runs for this service now, with the fixture in the place of `ragon-rescue`.
    fn command(&self, label: &str) -> Command {
        let text = fs::read_to_string(self.definition(label)).unwrap();
        let list = text
            .split_once("<array>")
            .unwrap()
            .1
            .split_once("</array>")
            .unwrap()
            .0;
        let mut args: Vec<String> = list
            .split("<string>")
            .skip(1)
            .map(|word| {
                word.split_once("</string>")
                    .unwrap()
                    .0
                    .replace("&amp;", "&")
            })
            .collect();
        let mut command = if args[0] == self.folders.rescue().to_str().unwrap() {
            let mut command = Command::new(fixture());
            command.arg(self.base());
            command
        } else {
            Command::new(&args[0])
        };
        command.args(args.split_off(1)).stdin(Stdio::null());
        command
    }

    fn start(&self, label: &str) -> Output {
        self.command(label).output().unwrap()
    }
}

/// What macOS answers when nothing of ours is switched off.
fn launchctl(args: &[&str]) -> Result<String> {
    match args {
        ["enable", "system/ai.dreamference.ragon-rescue"] => Ok(String::new()),
        ["print-disabled", "system"] => Ok(format!(
            "disabled services = {{\n\t\"com.example.other\" => disabled\n\t\"{JOB}\" => enabled\n}}\n"
        )),
        _ => Err(format!("launchctl {args:?}")),
    }
}

/// Prints which version it is and its arguments; with `HOLD` it then runs until it is killed.
fn script(path: &Path, version: &str) {
    let text = format!("#!/bin/sh\necho {version} \"$@\"\n[ -z \"$HOLD\" ] || exec sleep 600\n");
    // By another program: one that this test has open for writing cannot start while another test forks.
    let written = Command::new("/bin/sh")
        .args(["-c", "printf %s \"$1\" > \"$0\" && chmod 755 \"$0\""])
        .arg(path)
        .arg(text)
        .status();
    assert!(written.unwrap().success());
}

fn fixture() -> PathBuf {
    let tests = std::env::current_exe().unwrap();
    tests
        .ancestors()
        .map(|folder| folder.join("examples/start_fixture"))
        .find(|program| program.is_file())
        .expect("build the example first: cargo test runs it, cargo test --test does not")
}

fn printed(output: &Output) -> (Option<i32>, String) {
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).trim().into(),
    )
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn every_service_starts_the_version_that_the_record_names() {
    let mac = Mac::new();
    let others = fs::read_to_string(mac.definition("com.example.other")).unwrap();
    mac.record(State::Adopting);
    mac.machine().guard_starts(true).unwrap();
    mac.machine().guards().unwrap();
    assert_eq!(
        fs::read_to_string(mac.definition("com.example.other")).unwrap(),
        others
    );
    // The set-up is not finished: the old paths, with their own arguments.
    let model = mac.old("model.json");
    let old = format!("old server --log /var/log/a & b {model}");
    assert_eq!(printed(&mac.start(NODE)), (Some(0), old.clone()));

    mac.record(State::Stable);
    mac.machine().guards().unwrap();
    let model = mac.layout().generation("0.9.13").join("node/model.json");
    let new = format!("new server --log /var/log/a & b {}", model.display());
    assert_eq!(printed(&mac.start(NODE)), (Some(0), new));
    assert_eq!(printed(&mac.start(SEARCH)), (Some(0), "new search".into()));

    // Repair, and no record at all: nothing starts, and one line says so.
    mac.record(State::Repair);
    let (code, why) = printed(&mac.start(NODE));
    assert!(
        code == Some(1) && why.contains("needs repair") && why.lines().count() == 1,
        "{why}"
    );
    fs::remove_file(mac.layout().record()).unwrap();
    let (code, why) = printed(&mac.start(NODE));
    assert!(
        code == Some(1) && why.contains("record is missing"),
        "{why}"
    );

    // The undo. launchd still has the guarded definition, and that starts the old program again.
    let mut loaded = mac.command(NODE);
    mac.record(State::Leaving);
    mac.machine().guard_starts(false).unwrap();
    fs::remove_file(mac.layout().record()).unwrap();
    assert_eq!(printed(&loaded.output().unwrap()), (Some(0), old.clone()));
    assert_eq!(printed(&mac.start(NODE)), (Some(0), old));
}

#[test]
fn the_undo_puts_back_exactly_what_was_there() {
    let mac = Mac::new();
    let before = mac.definitions();
    mac.record(State::Adopting);
    for _ in 0..2 {
        mac.machine().guard_starts(true).unwrap();
        mac.machine().guards().unwrap();
        assert_ne!(mac.definitions(), before);
    }
    for _ in 0..2 {
        mac.machine().guard_starts(false).unwrap();
        assert_eq!(mac.definitions(), before);
    }
    // macOS reads the guarded definition, too.
    if cfg!(target_os = "macos") {
        mac.machine().guard_starts(true).unwrap();
        let read = |args: &[&str]| {
            let mut command = Command::new("/usr/bin/plutil");
            command
                .args(args)
                .arg(mac.definition(NODE))
                .output()
                .unwrap()
        };
        assert!(read(&["-lint"]).status.success());
        let first = read(&["-extract", "ProgramArguments.0", "raw", "-o", "-"]);
        assert_eq!(printed(&first).1, mac.folders.rescue().to_str().unwrap());
        mac.machine().guard_starts(false).unwrap();
    }
    // One that was uninstalled meanwhile does not come back, and another program's stays as it is.
    mac.machine().guard_starts(true).unwrap();
    fs::remove_file(mac.definition(SEARCH)).unwrap();
    mac.define(NODE, &["/usr/bin/true"]);
    let mut now = mac.definitions();
    now.remove(&mac.definition(JOB));
    mac.machine().guard_starts(false).unwrap();
    assert_eq!(mac.definitions(), now);
}

#[test]
fn a_boot_job_that_would_not_run_is_found() {
    fn off(_: &[&str]) -> Result<String> {
        Ok(format!("\t\"{JOB}\" => disabled\n"))
    }
    let mac = Mac::new();
    mac.record(State::Stable);
    mac.machine().guard_starts(true).unwrap();
    mac.machine().guards().unwrap();
    let file = mac.definition(JOB);
    let text = fs::read_to_string(&file).unwrap();
    let rescue = mac.folders.rescue();
    let args = format!(
        "<string>{}</string>\n\t\t<string>--resume</string>",
        rescue.display()
    );
    assert!(
        text.contains(&args) && text.contains("<key>RunAtLoad</key>\n\t<true/>"),
        "{text}"
    );
    if cfg!(target_os = "macos") {
        let lint = Command::new("/usr/bin/plutil")
            .arg("-lint")
            .arg(&file)
            .output()
            .unwrap();
        assert!(lint.status.success());
    }

    let switched_off = Machine {
        tool: off,
        ..mac.machine()
    };
    assert!(
        switched_off
            .guards()
            .unwrap_err()
            .contains("is switched off")
    );
    fs::write(&file, text.replace("--resume", "--status")).unwrap();
    assert!(mac.machine().guards().unwrap_err().contains("was changed"));
    fs::remove_file(&file).unwrap();
    assert!(
        mac.machine()
            .guards()
            .unwrap_err()
            .contains("cannot be read")
    );
    mac.machine().guard_starts(true).unwrap();
    mac.machine().guards().unwrap();
    let program = fs::read(&rescue).unwrap();
    fs::remove_file(&rescue).unwrap();
    assert!(
        mac.machine()
            .guards()
            .unwrap_err()
            .contains("nothing would run at boot")
    );
    fs::write(&rescue, program).unwrap();

    // Another installation of this machine still needs it.
    let other = mac.folders.state.join("502");
    fs::create_dir(&other).unwrap();
    fs::copy(mac.layout().record(), other.join("record.json")).unwrap();
    mac.machine().guard_starts(false).unwrap();
    assert!(file.exists());
    fs::remove_dir_all(other).unwrap();
    mac.machine().guard_starts(false).unwrap();
    assert!(!file.exists());
}

/// Somebody got past the fence after the set-up (the limit of the Windows rule, or root on a Mac) and put
/// another program at the old path: no service starts it, and the next boot names it.
#[test]
fn a_changed_program_at_an_old_path_is_never_started_and_is_reported() {
    let mac = Mac::new();
    mac.record(State::Stable);
    mac.machine().guard_starts(true).unwrap();
    let old = PathBuf::from(mac.old("ragon"));
    fs::remove_file(&old).unwrap();
    script(&old, "changed");
    for (service, starts) in [(NODE, "new server"), (SEARCH, "new search")] {
        let (code, out) = printed(&mac.start(service));
        assert!(code == Some(0) && out.starts_with(starts), "{out}");
    }
    let engine = &mut Engine {
        layout: &mac.layout(),
        host: &mut mac.machine(),
        enabled: true,
    };
    let why = engine.resume().unwrap_err();
    // Linux has no fence yet: there the check fails at the first path.
    assert!(why.contains(mac.base().to_str().unwrap()), "{why}");
    if cfg!(target_os = "macos") {
        assert!(why.contains(old.to_str().unwrap()), "{why}");
    }
    assert!(printed(&mac.start(NODE)).1.starts_with("new server"));
}

/// What the boot job does with the real parts. Closing the old paths needs root, so here they are open,
/// as if somebody had opened them before the restart.
#[cfg(target_os = "macos")]
#[test]
fn only_a_restart_ends_the_set_up_and_open_old_paths_undo_it() {
    let mac = Mac::new();
    let before = mac.definitions();
    mac.record(State::Adopting);
    mac.machine().guard_starts(true).unwrap();
    let guarded = mac.definitions();
    let resume = |boot: String| {
        let path = mac.layout().record();
        let mut record = Record::read(&mac.layout()).unwrap().unwrap();
        record.boot = Some(boot);
        // No copy was made here.
        record.copy = FirstCopy::Unsealed;
        record.prepared = true;
        atomic_write(&path, &serde_json::to_vec(&record).unwrap()).unwrap();
        let engine = &mut Engine {
            layout: &mac.layout(),
            host: &mut mac.machine(),
            enabled: true,
        };
        engine.resume().unwrap()
    };
    let now = mac.machine().boot().unwrap();
    assert!(matches!(resume(now), Outcome::Restart));
    assert_eq!(mac.definitions(), guarded);
    // The machine has restarted. While the job is withheld, the guards start the old version.
    let old = mac.start(SEARCH);
    assert_eq!(printed(&old), (Some(0), "old search".into()));
    match resume("the boot before".into()) {
        Outcome::Returned(why) => assert!(why.contains("can still be changed"), "{why}"),
        _ => panic!("the set-up was finished with open paths"),
    }
    assert_eq!(mac.definitions(), before);
    assert!(!mac.layout().record().exists());
}

#[test]
fn a_service_holds_its_lock_while_it_runs() {
    let mac = Mac::new();
    mac.record(State::Stable);
    mac.machine().guard_starts(true).unwrap();
    let mut command = mac.command(NODE);
    let mut service = Running(
        command
            .env("HOLD", "1")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut line = String::new();
    BufReader::new(service.0.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(line.starts_with("new server"), "{line}");
    let (code, why) = printed(&mac.start(NODE));
    assert!(code == Some(1) && why.contains("runs already"), "{why}");
    assert_eq!(
        printed(&mac.start(SEARCH)).0,
        Some(0),
        "another service has another lock"
    );
    drop(service);
    assert_eq!(printed(&mac.start(NODE)).0, Some(0));
}

#[test]
fn a_missing_changed_or_broken_entry_is_found() {
    let mac = Mac::new();
    mac.record(State::Stable);
    let open = mac.machine().guards().unwrap_err();
    assert!(open.contains("without asking the update record"), "{open}");
    mac.machine().guard_starts(true).unwrap();
    mac.machine().guards().unwrap();
    let guarded = fs::read_to_string(mac.definition(NODE)).unwrap();
    let broken = |change: &dyn Fn()| {
        change();
        let why = mac.machine().guards().unwrap_err();
        fs::write(mac.definition(NODE), &guarded).unwrap();
        mac.machine().guards().unwrap();
        why
    };
    let why = broken(&|| fs::remove_file(mac.definition(NODE)).unwrap());
    assert!(why.contains("changed or removed"), "{why}");
    let changed = guarded.replace("<string>server</string>", "<string>other</string>");
    let why = broken(&|| fs::write(mac.definition(NODE), &changed).unwrap());
    assert!(why.contains("changed or removed"), "{why}");
    let why = broken(&|| mac.define(NODE, &[&mac.old("ragon"), "server"]));
    assert!(why.contains("without asking the update record"), "{why}");
    fs::remove_file(mac.layout().generation("0.9.13").join("node/ragon")).unwrap();
    let why = mac.machine().guards().unwrap_err();
    assert!(why.contains("cannot start"), "{why}");
}

#[test]
fn a_service_that_no_guard_can_move_stops_the_set_up_before_it_changes_one() {
    let mac = Mac::new();
    mac.record(State::Adopting);
    let ragon = mac.old("ragon");
    let shell = format!("exec {ragon} server");
    symlink(mac.old("ragon"), mac.base().join("link")).unwrap();
    for args in [
        vec!["/bin/sh", "-c", &shell],
        vec![&ragon, &format!("--bin={ragon}")],
    ] {
        mac.define(SEARCH, &args);
        let before = mac.definitions();
        let why = mac.machine().guard_starts(true).unwrap_err();
        assert!(
            why.contains(SEARCH) && why.contains("cannot be guarded"),
            "{why}"
        );
        assert_eq!(mac.definitions(), before);
    }
    // A link to an old path is one.
    mac.define(SEARCH, &[mac.base().join("link").to_str().unwrap()]);
    mac.machine().guard_starts(true).unwrap();
    mac.record(State::Stable);
    assert_eq!(printed(&mac.start(SEARCH)), (Some(0), "new".into()));
}

/// Tracker #3867: the saved definitions become those of root's services again.
#[test]
fn a_saved_definition_that_a_user_can_write_is_not_put_back() {
    fn theirs(path: &Path) -> Result<()> {
        if path.extension().is_some_and(|end| end == "plist") {
            return Err(format!("a user can write {}", path.display()));
        }
        Ok(())
    }
    let mac = Mac::new();
    mac.record(State::Stable);
    mac.machine().guard_starts(true).unwrap();
    let guarded = mac.definitions();
    let mut machine = Machine {
        trusted: theirs,
        ..mac.machine()
    };
    for said in [
        machine.guards(),
        machine.guard_starts(true),
        machine.guard_starts(false),
    ] {
        assert!(said.unwrap_err().contains("a user can write"));
    }
    assert_eq!(mac.definitions(), guarded);
    mac.machine().guard_starts(false).unwrap();
    assert_ne!(mac.definitions(), guarded);
}

/// Tracker #3867: a lock that is another file as well is given to no service, and no definition is changed
/// before that is known. Everything here passes as root's.
#[test]
fn a_lock_with_another_name_is_given_to_no_service() {
    use std::os::unix::fs::MetadataExt;
    for label in [NODE, SEARCH] {
        let mac = Mac::new();
        mac.record(State::Stable);
        let other = mac.base().join("of somebody else");
        fs::write(&other, "stays").unwrap();
        let services = mac.layout().state.join("services");
        fs::create_dir_all(&services).unwrap();
        fs::hard_link(&other, services.join(format!("{label}.lock"))).unwrap();
        let looks = || {
            let data = fs::metadata(&other).unwrap();
            let text = fs::read_to_string(&other).unwrap();
            (data.uid(), data.gid(), data.mode(), text)
        };
        let (before, definitions) = (looks(), mac.definitions());
        let why = mac.machine().guard_starts(true).unwrap_err();
        assert!(why.contains(label), "{why}");
        assert_eq!(looks(), before, "{label}");
        assert_eq!(mac.definitions(), definitions, "{label}");
        fs::remove_file(&other).unwrap();
        mac.machine().guard_starts(true).unwrap();
    }
}
