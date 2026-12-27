//! A service of the node that is made after the set-up (tracker #3882): `ragon-rescue --guard=<service>`,
//! with real files and locks on a test install. The service manager is a stand-in.
#![cfg(windows)]

#[expect(dead_code, reason = "the other tests of Windows use the rest")]
mod windows;

use ragon_update_rollback::cli::Io;
use ragon_update_rollback::machine::{Machine, Place, Running, Service, Services};
use ragon_update_rollback::*;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use windows::{alone, plain, schtasks, whoami};

const NODE: &str = "ragon-node";
const NIGHT: &str = "ragon-node-night";

#[derive(Default)]
struct StandIn {
    services: RefCell<BTreeMap<String, Service>>,
    refuses: Cell<bool>,
}

impl StandIn {
    fn define(&self, name: &str, command: &str) {
        let service = Service {
            name: name.into(),
            command: command.into(),
            account: whoami(),
            alone: true,
            disabled: false,
        };
        self.services.borrow_mut().insert(name.into(), service);
    }

    fn command(&self, name: &str) -> String {
        self.services.borrow()[name].command.clone()
    }
}

impl Services for StandIn {
    fn all(&self) -> Result<Vec<Service>> {
        Ok(self.services.borrow().values().cloned().collect())
    }
    fn set(&self, name: &str, command: &str) -> Result<()> {
        if self.refuses.get() {
            return Err("access is denied".into());
        }
        self.services.borrow_mut().get_mut(name).unwrap().command = command.into();
        Ok(())
    }
    fn running(&self, _: &str) -> Result<Running> {
        Ok(Running::No)
    }
    fn start(&self, name: &str) -> Result<()> {
        Err(name.into())
    }
    fn stop(&self, name: &str) -> Result<()> {
        Err(name.into())
    }
    fn home(&self, _: &str) -> Result<Option<PathBuf>> {
        Ok(None)
    }
}

struct Node {
    _root: tempfile::TempDir,
    folders: Folders,
    place: Place,
    /// For the rest of the test, as the machine asks for one that outlives it.
    manager: &'static StandIn,
    night: String,
    /// All tests of this file have one stand-in boot job.
    _turn: std::sync::MutexGuard<'static, ()>,
}

impl Node {
    /// A node that was set up while it had its own service alone, and then got the one beside it.
    fn new() -> Self {
        let turn = alone();
        let root = tempfile::tempdir().unwrap();
        let base = plain(root.path());
        let installed = base.join("Program Files\\Ragon");
        let ragon = installed.join("current\\bin\\ragon.exe");
        for folder in ["state", "generations"] {
            fs::create_dir_all(base.join(folder)).unwrap();
        }
        fs::create_dir_all(ragon.parent().unwrap()).unwrap();
        fs::write(&ragon, "old").unwrap();
        let node = Self {
            folders: Folders {
                generations: base.join("generations"),
                state: base.join("state"),
            },
            place: Place::new(
                Installed {
                    node: Some(installed),
                    ..Installed::default()
                },
                None,
            ),
            manager: Box::leak(Box::default()),
            night: format!(
                "\"{}\" night node --service {NIGHT} --jobs-dir C:\\j",
                ragon.display()
            ),
            _root: root,
            _turn: turn,
        };
        node.manager.define(
            NODE,
            &format!("\"{}\" server run --service", ragon.display()),
        );
        fs::write(node.folders.rescue(), "rescue").unwrap();
        let place = serde_json::to_vec(&node.place).unwrap();
        fs::write(node.layout().state.join("place.json"), place).unwrap();
        let program = node.layout().generation("0.9.13").join("node\\bin");
        fs::create_dir_all(&program).unwrap();
        fs::write(program.join("ragon.exe"), "new").unwrap();
        node.record(State::Stable);
        node.machine().guard_starts(true).unwrap();
        node.manager.define(NIGHT, &node.night);
        node
    }

    fn layout(&self) -> Layout {
        Layout {
            reserve_bytes: 0,
            ..Layout::windows(&self.folders, &self.place.installed)
        }
    }

    fn machine(&self) -> Machine<'_> {
        Machine {
            trusted: |_| Ok(()),
            services: self.manager,
            tool: schtasks,
            ..Machine::new(&self.folders, &self.place)
        }
    }

    fn record(&self, state: State) {
        let generation = |version: &str| Generation {
            id: version.into(),
            version: version.into(),
            manifest: String::new(),
        };
        // A record of a running operation names it and its target, or it is refused as a whole.
        let busy = matches!(state, State::Claimed | State::Held | State::Checking);
        let record = Record {
            format: FORMAT,
            state,
            installed: generation("0.9.13"),
            previous: None,
            activated: 0,
            since: None,
            operation: busy.then_some(Operation::Update),
            target: busy.then(|| generation("0.9.14")),
            operation_id: String::new(),
            asked_by: "test".into(),
            was_healthy: true,
            returning: false,
            retries: 0,
            result: String::new(),
            leftovers: Vec::new(),
            boot: None,
            copy: Default::default(),
            prepared: false,
            tried: None,
            watchdog: None,
        };
        let record = serde_json::to_vec(&record).unwrap();
        atomic_write(&self.layout().record(), &record).unwrap();
    }

    fn rescue(&self, args: &[&str]) -> (i32, String) {
        self.rescue_with(args, |_| Ok(()))
    }

    fn rescue_with(&self, args: &[&str], trusted: fn(&std::path::Path) -> Result<()>) -> (i32, String) {
        let mut out = Vec::new();
        let mut io = Io {
            input: &mut std::io::empty(),
            out: &mut out,
            terminal: false,
        };
        let manager = self.manager;
        let code = rescue::run_on(
            &self.folders,
            trusted,
            &|machine| with(machine, manager),
            args,
            &mut io,
        );
        (code, String::from_utf8(out).unwrap().trim().into())
    }

    fn guarded(&self) -> String {
        let rescue = self.folders.rescue();
        format!("\"{}\" --start={NIGHT} -- {}", rescue.display(), self.night)
    }
}

fn with<'a>(machine: Machine<'a>, manager: &'static StandIn) -> Machine<'a> {
    Machine {
        services: manager,
        tool: schtasks,
        ..machine
    }
}

/// Without its guard no update and no rollback would run any more.
#[test]
fn a_service_made_after_the_set_up_gets_its_guard() {
    for state in [State::Stable, State::Adopting] {
        let node = Node::new();
        node.record(state);
        let why = node.machine().guards().unwrap_err();
        assert!(
            why.contains("starts without asking the update record"),
            "{why}"
        );
        let node_line = node.manager.command(NODE);
        for name in [NIGHT, "RAGON-Node-Night"] {
            assert_eq!(
                node.rescue(&[&format!("--guard={name}")]),
                (0, String::new())
            );
            assert_eq!(node.manager.command(NIGHT), node.guarded());
            node.machine().guards().unwrap();
        }
        assert!(
            node.layout()
                .state
                .join(format!("services/{NIGHT}.lock"))
                .is_file()
        );
        assert_eq!(node.manager.command(NODE), node_line);
        // The undo puts back the command line that it was made with.
        node.machine().guard_starts(false).unwrap();
        assert_eq!(node.manager.command(NIGHT), node.night);
    }
}

/// It was removed, and an administrator makes it again.
#[test]
fn a_guarded_service_that_was_made_anew_gets_its_guard_again() {
    let node = Node::new();
    assert_eq!(node.rescue(&["--guard=ragon-node-night"]).0, 0);
    let gone = node.manager.services.borrow_mut().remove(NIGHT);
    assert!(gone.is_some());
    assert!(node.machine().guards().is_err());
    node.manager.define(NIGHT, &node.night);
    assert_eq!(node.rescue(&["--guard=ragon-node-night"]).0, 0);
    assert_eq!(node.manager.command(NIGHT), node.guarded());
    node.machine().guards().unwrap();
}

#[test]
fn what_cannot_get_a_guard_stays_as_it_was_and_the_answer_says_why() {
    let node = Node::new();
    let saved = node
        .layout()
        .state
        .join(format!("services/{NIGHT}.service"));
    let refused = |name: &str, wanted: &str| {
        let (code, said) = node.rescue(&[&format!("--guard={name}")]);
        assert!(code == 1 && said.contains(wanted), "{name}: {code} {said}");
        assert_eq!(node.manager.command(NIGHT), node.night);
        assert!(!saved.exists(), "{said}");
    };
    node.manager.refuses.set(true);
    refused(NIGHT, "access is denied");
    node.manager.refuses.set(false);
    // Another program's service, and none.
    node.manager.define("Other", r"C:\other.exe run");
    refused("Other", "starts no installed program");
    assert_eq!(node.manager.command("Other"), r"C:\other.exe run");
    refused("missing", "starts no installed program");
    for state in [
        State::Kept,
        State::Fallback,
        State::Claimed,
        State::Held,
        State::Checking,
        State::Repair,
        State::Leaving,
    ] {
        node.record(state);
        refused(NIGHT, "is unfinished");
    }
    // Not while an update runs.
    node.record(State::Stable);
    let lock = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(node.layout().state.join("update.lock"))
        .unwrap();
    lock.lock().unwrap();
    refused(NIGHT, "");
    drop(lock);
    fs::remove_file(node.layout().record()).unwrap();
    refused(NIGHT, "");
}

#[test]
fn the_single_service_guard_checks_the_saved_definitions_before_changing_one() {
    let node = Node::new();
    let trusted = |path: &std::path::Path| {
        if path.ends_with("services") {
            Err("untrusted service definitions".into())
        } else {
            Ok(())
        }
    };
    let (code, said) = node.rescue_with(&[&format!("--guard={NIGHT}")], trusted);
    assert_eq!(code, 1);
    assert!(said.contains("untrusted service definitions"), "{said}");
    assert_eq!(node.manager.command(NIGHT), node.night);
}
