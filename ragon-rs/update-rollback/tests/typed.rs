//! A command beside `ragon` that somebody starts at its old path (cases B4 and C3, tracker #1253), on every
//! system: the program is `examples/typed_fixture.rs`, copied to the old path and into both versions.

mod support;

use ragon_update_rollback::machine::Place;
use ragon_update_rollback::*;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use support::{N, N1};

struct Machine {
    _folder: tempfile::TempDir,
    root: PathBuf,
    /// The command at its old path.
    old: PathBuf,
    layout: Layout,
}

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn fixture() -> PathBuf {
    let own = std::env::current_exe().unwrap();
    own.ancestors()
        .map(|folder| folder.join("examples").join(exe("typed_fixture")))
        .find(|path| path.is_file())
        .expect("build the example first: cargo test does it, cargo test --test does not")
}

impl Machine {
    /// Never set up: there is no state folder.
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        // A Mac's folder for temporary files is behind a link.
        let root = folder.path().canonicalize().unwrap();
        let client = root.join("bin");
        fs::create_dir_all(&client).unwrap();
        let old = client.join(exe("ragon-search"));
        fs::copy(fixture(), &old).unwrap();
        let installed = Installed {
            client: Some(client),
            user: Some("501".into()),
            ..Installed::default()
        };
        let layout = Layout {
            reserve_bytes: 0,
            ..Place::new(installed, None).layout(&folders(&root))
        };
        Self {
            _folder: folder,
            root,
            old,
            layout,
        }
    }

    fn set_up(&self) {
        fs::create_dir_all(&self.layout.state).unwrap();
        fs::create_dir_all(&self.layout.generations).unwrap();
        let installed = serde_json::json!({
            "client": self.old.parent().unwrap(), "app": null, "node": null, "venv": null, "user": "501",
        });
        let place = serde_json::json!({ "format": 1, "installed": installed, "config": null });
        fs::write(self.layout.state.join("place.json"), place.to_string()).unwrap();
        let kept = |version: &str| {
            let source = self.root.join("unpacked").join(version);
            fs::create_dir_all(source.join("client")).unwrap();
            fs::copy(fixture(), source.join("client").join(exe("ragon-search"))).unwrap();
            let launch = Launch::default();
            build(
                &self.layout,
                version,
                version,
                &source,
                &launch,
                &BTreeMap::new(),
            )
            .unwrap()
        };
        let record = Record {
            format: FORMAT,
            state: State::Stable,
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
            tried: None,
            copy: FirstCopy::Sealed,
            prepared: false,
            watchdog: None,
        };
        self.write(&record);
    }

    fn write(&self, record: &Record) {
        atomic_write(&self.layout.record(), &serde_json::to_vec(record).unwrap()).unwrap();
    }

    fn record(&self) -> Record {
        Record::read(&self.layout).unwrap().unwrap()
    }

    fn of(&self, version: &str) -> PathBuf {
        let client = self.layout.generation(version).join("client");
        client.join(exe("ragon-search"))
    }

    fn typed(&self, program: &Path) -> Output {
        let mut command = Command::new(program);
        command.arg(&self.root).args(["two words", "\"q\"", ""]);
        command.output().unwrap()
    }

    /// Which program ran, with the arguments and the exit code of the one that was typed.
    fn runs(&self, program: &Path) -> PathBuf {
        let ran = self.typed(program);
        let out = String::from_utf8(ran.stdout.clone()).unwrap();
        let (path, args) = out
            .trim_end()
            .split_once('\n')
            .unwrap_or_else(|| panic!("{ran:?}"));
        assert_eq!(args, r#"["two words", "\"q\"", ""]"#);
        assert_eq!(ran.status.code(), Some(7));
        Path::new(path).canonicalize().unwrap()
    }
}

fn folders(root: &Path) -> Folders {
    Folders {
        generations: root.join("generations"),
        state: root.join("state"),
    }
}

fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap()
}

#[test]
fn a_command_at_its_old_path_starts_the_installed_version() {
    let machine = Machine::new();
    assert_eq!(
        machine.runs(&machine.old),
        real(&machine.old),
        "never set up"
    );

    machine.set_up();
    assert_eq!(machine.runs(&machine.old), real(&machine.of(N1)));
    assert_eq!(machine.runs(&machine.of(N1)), real(&machine.of(N1)));
    // After a rollback.
    let record = machine.record();
    machine.write(&Record {
        installed: record.previous.clone().unwrap(),
        previous: None,
        ..record.clone()
    });
    assert_eq!(machine.runs(&machine.old), real(&machine.of(N)));
    // While rollback is being set up, the old paths count.
    machine.write(&Record {
        state: State::Adopting,
        ..record
    });
    assert_eq!(machine.runs(&machine.old), real(&machine.old));
}

#[test]
fn a_command_says_in_one_line_why_nothing_starts() {
    let machine = Machine::new();
    machine.set_up();
    let refused = |why: &str| {
        let ran = machine.typed(&machine.old);
        let said = String::from_utf8(ran.stderr).unwrap();
        assert_eq!(
            (ran.status.code(), ran.stdout.len()),
            (Some(1), 0),
            "{said}"
        );
        assert!(said.contains(why) && said.lines().count() == 1, "{said}");
    };
    let record = machine.record();
    machine.write(&Record {
        state: State::Held,
        operation: Some(Operation::Rollback),
        target: record.previous.clone(),
        ..record.clone()
    });
    refused("unfinished");
    machine.write(&record);
    fs::remove_file(machine.of(N1)).unwrap();
    refused("is missing");
    fs::write(machine.layout.record(), "torn").unwrap();
    refused("record.json");
}

/// Every user may create the state folder of Windows, and must not stop another one with it.
#[test]
fn a_record_that_a_user_wrote_stops_nothing_on_windows() {
    let machine = Machine::new();
    machine.set_up();
    let nobody = |_: &Path| Err("a user can change it".to_string());
    let done = hand_over_in(&folders(&machine.root), nobody, &machine.old, &[]);
    if cfg!(windows) {
        assert_eq!(done, Ok(()));
    } else {
        assert_eq!(done, Err("a user can change it".into()));
    }
}
