//! An update and a rollback of a Windows node by the record alone (tracker #217): real files, locks and
//! programs. The service manager is a stand-in that starts what the real one would; the last test, which
//! changes the machine, has the real one.
#![cfg(windows)]

mod administrator;
mod not_root;
mod windows;

use not_root::{NotRoot, with_release};
use ragon_update_rollback::machine::{Machine, Place, Running, Service, Services};
use ragon_update_rollback::*;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
use windows::{
    Gone, alone, example, plain, powershell, printed, sc, schtasks, started_by, state, system,
    wait_for, whoami,
};

#[test]
fn atomic_write_succeeds_when_record_json_is_briefly_held_open() {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    let folder = tempfile::tempdir().unwrap();
    let record = folder.path().join("record.json");
    fs::write(&record, b"old").unwrap();
    let reader = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&record)
        .unwrap();
    let (begin, wait) = std::sync::mpsc::channel();
    let close = std::thread::spawn(move || {
        wait.recv().unwrap();
        std::thread::sleep(Duration::from_millis(350));
        drop(reader);
    });

    begin.send(()).unwrap();
    let written = atomic_write(&record, b"new");
    close.join().unwrap();

    written.unwrap();
    assert_eq!(fs::read(&record).unwrap(), b"new");
    assert!(!record.with_extension("json.new").exists());
}

const NODE: &str = "ragon-node";
const SEARCH: &str = "ragon-search";
const OLD: &str = "0.9.12";
const NEW: &str = "0.9.13";
const NEXT: &str = "0.9.14";

/// The service manager. A service that somebody stopped has no program.
struct StandIn {
    base: PathBuf,
    services: Mutex<BTreeMap<String, (Service, Option<Child>)>>,
    /// Every service that was asked to stop.
    asked: Mutex<Vec<String>>,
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
        let mut services = self.services.lock().unwrap();
        services.insert(name.into(), (service, None));
    }

    fn change(&self, name: &str, change: impl FnOnce(&mut Service)) {
        change(&mut self.services.lock().unwrap().get_mut(name).unwrap().0);
    }

    /// Its program ends as after a fault.
    fn crash(&self, name: &str) {
        let mut services = self.services.lock().unwrap();
        let program = services.get_mut(name).unwrap().1.as_mut().unwrap();
        program.kill().unwrap();
        program.wait().unwrap();
    }
}

impl Services for StandIn {
    fn all(&self) -> Result<Vec<Service>> {
        let services = self.services.lock().unwrap();
        Ok(services
            .values()
            .map(|(service, _)| service.clone())
            .collect())
    }
    fn set(&self, name: &str, command: &str) -> Result<()> {
        self.change(name, |service| service.command = command.into());
        Ok(())
    }
    fn running(&self, name: &str) -> Result<Running> {
        let mut services = self.services.lock().unwrap();
        Ok(match &mut services.get_mut(name).unwrap().1 {
            None => Running::No,
            Some(program) => match program.try_wait().unwrap() {
                None => Running::Yes(program.id()),
                Some(_) => Running::Failed,
            },
        })
    }
    fn start(&self, name: &str) -> Result<()> {
        let mut services = self.services.lock().unwrap();
        let (service, program) = services.get_mut(name).unwrap();
        if service.disabled {
            return Err("it is disabled".into());
        }
        let rescue = self.base.join("generations").join("ragon-rescue.exe");
        let started = started_by(&service.command, &rescue, &self.base)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        *program = Some(started.unwrap());
        Ok(())
    }
    fn stop(&self, name: &str) -> Result<()> {
        self.asked.lock().unwrap().push(name.into());
        let program = self
            .services
            .lock()
            .unwrap()
            .get_mut(name)
            .unwrap()
            .1
            .take();
        if let Some(mut program) = program {
            program.kill().unwrap();
            program.wait().unwrap();
        }
        Ok(())
    }
    fn home(&self, _: &str) -> Result<Option<PathBuf>> {
        Ok(Some(self.base.join("service-home")))
    }
}

struct Node {
    /// Never freed, so that a [`Machine`] of any lifetime can have it.
    manager: &'static StandIn,
    folders: Folders,
    place: Place,
    root: tempfile::TempDir,
    _turn: MutexGuard<'static, ()>,
}

impl Drop for Node {
    fn drop(&mut self) {
        // They run from the folder that goes next.
        for name in [NODE, SEARCH] {
            let _ = self.manager.stop(name);
        }
    }
}

impl Node {
    /// A node before its set-up: the services are there and none was started.
    fn installed() -> Self {
        let turn = alone();
        let root = tempfile::tempdir().unwrap();
        let base = plain(root.path());
        for folder in ["state", "generations", "jobs"] {
            fs::create_dir_all(base.join(folder)).unwrap();
        }
        let place = installed(&base);
        let folders = Folders {
            generations: base.join("generations"),
            state: base.join("state"),
        };
        // `prepare_rescue` closes the folders to all but administrators, which these tests are not.
        fs::write(folders.rescue(), "rescue").unwrap();
        let node = Self {
            manager: Box::leak(Box::new(StandIn {
                base: base.clone(),
                services: Mutex::default(),
                asked: Mutex::default(),
            })),
            folders,
            place,
            root,
            _turn: turn,
        };
        let ragon = base.join(r"Ragon\current\bin\ragon.exe");
        let (ragon, jobs) = (ragon.display(), base.join("jobs"));
        let jobs = jobs.display();
        node.manager.define(
            NODE,
            &format!(r#""{ragon}" server run --jobs-dir "{jobs}" -- engine"#),
        );
        node.manager.define(SEARCH, &format!(r#""{ragon}" search"#));
        node
    }

    /// A node of the version `NEW` that was updated from `OLD`, and whose services run.
    fn new() -> Self {
        let node = Self::installed();
        let layout = node.layout();
        fs::write(
            layout.state.join("place.json"),
            serde_json::to_vec(&node.place).unwrap(),
        )
        .unwrap();
        write_record(&layout, &node.base());
        node.machine().guard_starts(true).unwrap();
        node.start_all();
        node.until(|| node.runs() == [(NODE, NEW), (SEARCH, NEW)]);
        node
    }

    fn start_all(&self) {
        for name in [NODE, SEARCH] {
            self.manager.start(name).unwrap();
        }
    }

    fn base(&self) -> PathBuf {
        plain(self.root.path())
    }

    fn layout(&self) -> Layout {
        Layout {
            reserve_bytes: 0,
            ..self.place.layout(&self.folders)
        }
    }

    fn machine(&self) -> Machine<'_> {
        replaced(self.manager, Machine::new(&self.folders, &self.place))
    }

    fn write(&self, record: &Record) {
        let bytes = serde_json::to_vec(record).unwrap();
        atomic_write(&self.layout().record(), &bytes).unwrap();
    }

    fn record(&self) -> Record {
        Record::read(&self.layout()).unwrap().unwrap()
    }

    fn ask(&self, args: &[&str]) -> (i32, String) {
        let mut out = Vec::new();
        let mut io = cli::Io {
            input: &mut std::io::empty(),
            out: &mut out,
            terminal: false,
        };
        let code = rescue::run_on(
            &self.folders,
            |_| Ok(()),
            &|machine| replaced(self.manager, machine),
            args,
            &mut io,
        );
        (code, String::from_utf8(out).unwrap())
    }

    fn update(&self, version: &str) -> Result<Outcome> {
        let layout = self.layout();
        let mut engine = Engine {
            layout: &layout,
            host: &mut self.machine(),
            enabled: true,
        };
        update(&mut engine, version, None)
    }

    /// The services that run, and the version of each.
    fn runs(&self) -> Vec<(&'static str, &'static str)> {
        runs(&self.base())
    }

    fn until(&self, done: impl Fn() -> bool) {
        until(&self.base(), done);
    }

    fn switch(&self, name: &str) {
        fs::write(self.base().join(name), "").unwrap();
    }
}

fn replaced<'a>(manager: &'a StandIn, machine: Machine<'a>) -> Machine<'a> {
    Machine {
        trusted: |_| Ok(()),
        services: manager,
        tool: schtasks,
        patience: Duration::from_secs(6),
        ..machine
    }
}

/// Programs at the old paths, and a user whose switch is on.
fn installed(base: &Path) -> Place {
    for folder in [r"Ragon\current\bin", "client"] {
        fs::create_dir_all(base.join(folder)).unwrap();
        fs::write(base.join(folder).join("ragon.exe"), "before the set-up").unwrap();
    }
    let config = base.join(r"home\.config\dreamference\config.toml");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, "[features]\nupdate_rollback = true\n").unwrap();
    let installed = Installed {
        client: Some(base.join("client")),
        node: Some(base.join("Ragon")),
        ..Installed::default()
    };
    Place::new(installed, Some(config))
}

/// The programs of a version, in the folder `to`.
fn version(to: &Path, version: &str, base: &Path) {
    for part in ["client", r"node\bin"] {
        let folder = to.join(part);
        fs::create_dir_all(&folder).unwrap();
        fs::copy(example("service_fixture"), folder.join("ragon.exe")).unwrap();
        fs::write(folder.join("version"), version).unwrap();
        fs::write(folder.join("base"), base.to_str().unwrap()).unwrap();
    }
    let rescue = format!("rescue of {version}");
    fs::write(to.join(r"client\ragon-rescue.exe"), rescue).unwrap();
}

/// The programs of the version `OLD` at the old paths of a node.
fn old_programs(base: &Path) {
    let unpacked = base.join("unpacked").join("old");
    version(&unpacked, OLD, base);
    for (from, to) in [("client", "client"), (r"node\bin", r"Ragon\current\bin")] {
        for file in ["ragon.exe", "version", "base"] {
            fs::copy(unpacked.join(from).join(file), base.join(to).join(file)).unwrap();
        }
    }
}

/// The version `NEW` is installed, and `OLD` is kept.
fn write_record(layout: &Layout, base: &Path) {
    let kept = |name: &str| {
        let source = base.join("unpacked").join(name);
        version(&source, name, base);
        build(
            layout,
            name,
            name,
            &source,
            &Launch::default(),
            &known_stores(),
        )
        .unwrap()
    };
    let record = Record {
        format: FORMAT,
        state: State::Stable,
        installed: kept(NEW),
        previous: Some(kept(OLD)),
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
    // The update saved the files that belong to no version; here there were none.
    let saved = layout.state.join("saved").join(OLD);
    fs::create_dir_all(&saved).unwrap();
    fs::write(saved.join("index.json"), "[]").unwrap();
    // The update makes them the administrators', and not the account's that runs it.
    let owned = Command::new(system("icacls.exe"))
        .arg(layout.state.join("saved"))
        .args(["/setowner", "*S-1-5-32-544", "/T"])
        .output();
    assert!(owned.unwrap().status.success());
}

/// What `ragon update` does with a release, whose `ragon-rescue` is `rescue` if that is given.
fn update(
    engine: &mut Engine<'_, Machine<'_>>,
    to: &str,
    rescue: Option<&[u8]>,
) -> Result<Outcome> {
    let stage = engine.stage_update()?;
    let base = fs::read_to_string(stage.folder.join(r"client\base")).unwrap();
    for part in ["client", "node"] {
        fs::remove_dir_all(stage.folder.join(part)).unwrap();
    }
    version(&stage.folder, to, base.as_ref());
    if let Some(program) = rescue {
        fs::write(stage.folder.join(r"client\ragon-rescue.exe"), program).unwrap();
    }
    engine.install(stage, to, known_stores(), "test")
}

fn runs(base: &Path) -> Vec<(&'static str, &'static str)> {
    let mut found = Vec::new();
    for (name, first) in [(NODE, "server"), (SEARCH, "search")] {
        for version in [OLD, NEW, NEXT] {
            if base.join(format!("ran-{version}-{first}")).exists() {
                found.push((name, version));
            }
        }
    }
    found
}

fn until(base: &Path, done: impl Fn() -> bool) {
    for _ in 0..400 {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("still {:?}", runs(base));
}

const BACK: [&str; 2] = ["--rollback", "--yes"];

#[test]
fn it_goes_back_when_the_launcher_cannot_start() {
    let node = Node::new();
    node.switch(&format!("dead-{NEW}"));
    let (code, out) = node.ask(&["--rollback", "--check", "--json"]);
    let plan: serde_json::Value = serde_json::from_str(&out).unwrap_or_default();
    assert_eq!((code, &plan["possible"]), (0, &true.into()), "{out}");
    assert_eq!(plan["stops"], serde_json::json!([NODE, SEARCH]));
    assert_eq!(plan["model_loads"], true);

    assert_eq!(
        node.ask(&BACK),
        (0, "Done: the previous version is installed.\n".into())
    );
    let record = node.record();
    assert_eq!(
        (record.state, &*record.installed.version),
        (State::Stable, OLD)
    );
    assert_eq!(node.runs(), [(NODE, OLD), (SEARCH, OLD)]);
    // What the rollback needed for itself is gone.
    let left: Vec<_> = fs::read_dir(node.layout().state.join("services"))
        .unwrap()
        .map(|item| item.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_none_or(|end| end != "service" && end != "lock")
        })
        .collect();
    assert!(left.is_empty(), "{left:?}");
    let (code, out) = node.ask(&BACK);
    assert!(code == 1 && out.contains("no previous version"), "{out}");
}

#[test]
fn an_update_runs_the_new_version_and_a_rollback_the_one_before_it() {
    if !administrator::can_run(is_administrator()) {
        return;
    }
    let node = Node::new();
    assert_eq!(node.update(NEXT), Ok(Outcome::Done));
    assert_eq!(node.runs(), [(NODE, NEXT), (SEARCH, NEXT)]);
    // Tracker #1867: the program that guards the starts comes with the version.
    let rescue = fs::read_to_string(node.folders.rescue()).unwrap();
    assert_eq!(rescue, format!("rescue of {NEXT}"));
    let record = node.record();
    let previous = record.previous.unwrap();
    assert_eq!(
        (&*record.installed.version, &*previous.version),
        (NEXT, NEW)
    );
    assert_eq!(node.ask(&BACK).0, 0);
    assert_eq!(node.runs(), [(NODE, NEW), (SEARCH, NEW)]);

    // A version whose node never answers is not installed.
    node.switch(&format!("dumb-{NEXT}"));
    let done = node.update(NEXT);
    assert!(matches!(done, Ok(Outcome::Returned(_))), "{done:?}");
    assert_eq!(node.record().installed.version, NEW);
    assert_eq!(node.runs(), [(NODE, NEW), (SEARCH, NEW)]);
}

/// What is set up: the version `OLD` at the old paths.
fn adoption() -> Adopt<'static> {
    Adopt {
        id: OLD,
        version: OLD,
        launch: Launch::default(),
        stores: known_stores(),
        asked_by: "test",
    }
}

/// The set-up of an installation whose services run, up to the restart.
fn set_up_until_the_restart<'a>(
    node: &'a Node,
    layout: &'a Layout,
    host: &'a mut NotRoot<'a>,
) -> Engine<'a, NotRoot<'a>> {
    node.start_all();
    node.until(|| node.runs() == [(NODE, OLD), (SEARCH, OLD)]);
    let mut engine = Engine {
        layout,
        host,
        enabled: true,
    };
    assert_eq!(engine.adopt(&adoption()), Ok(Outcome::Restart));
    // Every service ends.
    for name in [NODE, SEARCH] {
        node.manager.stop(name).unwrap();
    }
    engine.host.boot = "after";
    engine
}

#[test]
fn a_node_is_set_up_and_goes_on_from_its_copy_after_the_restart() {
    let node = Node::installed();
    old_programs(&node.base());
    let layout = node.layout();
    let mut host = NotRoot::new(with_release(node.machine(), OLD));
    let mut engine = set_up_until_the_restart(&node, &layout, &mut host);
    node.start_all();
    node.until(|| node.runs() == [(NODE, OLD), (SEARCH, OLD)]);
    assert_eq!(engine.resume(), Ok(Outcome::Adopted));
    let record = node.record();
    assert_eq!(
        (record.state, &*record.installed.version),
        (State::Stable, OLD)
    );
    let (code, out) = node.ask(&BACK);
    assert!(code == 1 && out.contains("no previous version"), "{out}");
    assert_eq!(node.update(NEXT), Ok(Outcome::Done));
    assert_eq!(node.runs(), [(NODE, NEXT), (SEARCH, NEXT)]);
    assert_eq!(node.ask(&BACK).0, 0);
    assert_eq!(node.runs(), [(NODE, OLD), (SEARCH, OLD)]);
}

/// Neither the launcher nor what a program says about itself shows this: only the search is of another
/// version.
#[test]
fn a_mixture_of_two_versions_is_not_set_up() {
    let node = Node::installed();
    old_programs(&node.base());
    let layout = node.layout();
    let search = node.base().join(r"client\ragon-search.exe");
    fs::copy(system("where.exe"), &search).unwrap();
    node.start_all();
    node.until(|| node.runs() == [(NODE, OLD), (SEARCH, OLD)]);
    let defined = || {
        let services = node.manager.all().unwrap().into_iter();
        services.map(|service| service.command).collect::<Vec<_>>()
    };
    let before_it = defined();
    let release = with_release(node.machine(), OLD);
    // First it was so all the time, then a writer comes after the first look.
    let write = move || {
        fs::copy(system("ping.exe"), &search).unwrap();
    };
    let before: fn(&Path) -> Vec<PathBuf> = |folder| {
        let items = fs::read_dir(folder).unwrap();
        let mut items: Vec<_> = items.map(|item| item.unwrap().path()).collect();
        items.sort();
        items
    };
    let generations = before(&node.folders.generations);
    let mut host = NotRoot::new(release);
    host.writer = Some(Box::new(write.clone()));
    for look in ["copy", "old paths"] {
        let mut engine = Engine {
            layout: &layout,
            host: &mut host,
            enabled: true,
        };
        let why = engine.adopt(&adoption()).unwrap_err();
        assert!(
            why.contains("ragon-search.exe is not of version 0.9.12"),
            "{look}: {why}"
        );
        assert_eq!(
            why.contains("Nothing was changed"),
            look == "old paths",
            "{why}"
        );
        assert!(!layout.record().exists(), "{look}");
        assert_eq!(defined(), before_it, "{look}");
        let left = before(&node.folders.generations);
        let rescue = |path: &&PathBuf| !path.ends_with(node.folders.rescue().file_name().unwrap());
        assert!(
            left.iter()
                .filter(rescue)
                .eq(generations.iter().filter(rescue)),
            "{look}: {left:?}"
        );
        // The old programs run on, except for the one that was replaced.
        assert_eq!(node.runs(), [(NODE, OLD), (SEARCH, OLD)]);
    }
}

/// Tracker #1980: what is compared is the copy, not what is still at the old paths.
#[test]
fn a_copied_plugin_mirror_of_another_version_is_refused_when_the_installed_one_is_gone() {
    let node = Node::installed();
    old_programs(&node.base());
    let mirror = node.base().join("plugins-mirror.tar.zst");
    fs::write(&mirror, "mirror of this version").unwrap();
    let layout = node.layout();
    let mut host = NotRoot::new(with_release(node.machine(), OLD));
    let (written, moved) = (mirror.clone(), mirror.clone());
    host.writer = Some(Box::new(move || {
        fs::write(&written, "mirror of another version").unwrap();
    }));
    host.writer_after = Some(Box::new(move || fs::remove_file(&moved).unwrap()));
    let mut engine = Engine {
        layout: &layout,
        host: &mut host,
        enabled: true,
    };
    let why = engine.adopt(&adoption()).unwrap_err();
    assert!(
        why.contains("plugins-mirror.tar.zst is not of version 0.9.12"),
        "{why}"
    );
    assert!(!layout.record().exists());
    // An installation without a mirror is set up.
    host.writer = None;
    host.writer_after = None;
    let layout = node.layout();
    assert!(!layout.old.iter().any(|old| old.path == mirror));
    let mut engine = Engine {
        layout: &layout,
        host: &mut host,
        enabled: true,
    };
    assert_eq!(engine.adopt(&adoption()), Ok(Outcome::Restart));
}

#[test]
fn a_service_that_did_not_come_up_after_the_restart_is_started_from_the_old_path() {
    let node = Node::installed();
    old_programs(&node.base());
    let layout = node.layout();
    let mut host = NotRoot::new(with_release(node.machine(), OLD));
    let mut engine = set_up_until_the_restart(&node, &layout, &mut host);
    node.start_all();
    node.until(|| node.runs() == [(NODE, OLD), (SEARCH, OLD)]);
    node.manager.crash(NODE);
    assert_eq!(engine.resume(), Ok(Outcome::Adopted));
    assert_eq!(node.record().state, State::Stable);
    assert_eq!(node.runs(), [(NODE, OLD), (SEARCH, OLD)]);
}

#[test]
fn an_old_version_that_no_longer_starts_gives_way_to_its_copy() {
    let node = Node::installed();
    old_programs(&node.base());
    let layout = node.layout();
    let mut host = NotRoot::new(with_release(node.machine(), OLD));
    let mut engine = set_up_until_the_restart(&node, &layout, &mut host);
    // A writer from before the restart had replaced one of the programs.
    let old = node.base().join(r"Ragon\current\bin\ragon.exe");
    fs::copy(system("where.exe"), old).unwrap();
    node.start_all();
    node.until(|| node.manager.running(NODE) == Ok(Running::Failed));
    for _ in 0..2 {
        let Ok(Outcome::Kept(why)) = engine.resume() else {
            panic!("the copy is not in use")
        };
        assert!(
            why.contains(&format!("copy of version {OLD} runs")),
            "{why}"
        );
        assert_eq!(node.record().state, State::Fallback);
        assert_eq!(node.runs(), [(NODE, OLD), (SEARCH, OLD)]);
    }
}

#[test]
fn a_previous_version_that_does_not_answer_gives_way_to_the_installed_one() {
    let node = Node::new();
    node.switch(&format!("dumb-{OLD}"));
    let (code, out) = node.ask(&BACK);
    assert!(
        code == 1 && out.contains("failed its health check"),
        "{out}"
    );
    assert_eq!(node.record().installed.version, NEW);
    assert_eq!(node.runs(), [(NODE, NEW), (SEARCH, NEW)]);
}

#[test]
fn a_service_that_somebody_stopped_stays_so_and_one_that_failed_starts_again() {
    let node = Node::new();
    node.manager.stop(SEARCH).unwrap();
    node.manager.crash(NODE);
    node.until(|| node.runs().is_empty());
    assert_eq!(node.ask(&BACK).0, 0);
    assert_eq!(node.runs(), [(NODE, OLD)]);
}

#[test]
fn a_job_a_session_and_a_service_that_would_not_return_stop_it_first() {
    let node = Node::new();
    let before = node.record();
    let refused = |word: &str| {
        let (code, out) = node.ask(&BACK);
        assert!(code == 1 && out.contains(word), "{word}: {out}");
        assert_eq!(node.runs(), [(NODE, NEW), (SEARCH, NEW)]);
        assert_eq!(node.record().installed, before.installed);
        assert_eq!(node.record().state, State::Stable);
        assert!(node.manager.asked.lock().unwrap().is_empty());
    };
    let job = node.base().join(r"jobs\1\record.json");
    fs::create_dir_all(job.parent().unwrap()).unwrap();
    fs::create_dir_all(node.base().join(r"jobs\repos\one.git")).unwrap();
    for status in ["running", "queued"] {
        fs::write(&job, format!("{{\"status\": \"{status}\"}}")).unwrap();
        refused("job 1");
    }
    fs::write(&job, "torn").unwrap();
    refused("record.json");
    fs::write(&job, "{\"status\": \"done\"}").unwrap();

    // Somebody works in the installed client, or in the one of before the set-up.
    for client in [
        node.layout().generation(NEW).join("client"),
        node.base().join("client"),
    ] {
        // Windows does not tell `C:\Client` from `c:\CLIENT`.
        let session = client.join("SESSION.exe");
        fs::copy(system("ping.exe"), &session).unwrap();
        let session = PathBuf::from(session.to_str().unwrap().to_uppercase());
        let mut person = Command::new(&session)
            .args(["-n", "600", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let id = person.id().to_string();
        refused(&id);
        person.kill().unwrap();
        person.wait().unwrap();
        fs::remove_file(&session).unwrap();
    }

    node.manager
        .change(SEARCH, |service| service.disabled = true);
    refused("disabled");
    node.manager
        .change(SEARCH, |service| service.disabled = false);
    let (code, out) = node.ask(&BACK);
    assert_eq!(code, 0, "{out}");
}

#[test]
fn data_that_the_previous_version_cannot_read_stops_it() {
    let node = Node::new();
    let data = node.base().join(r"home\.ragon");
    fs::create_dir_all(&data).unwrap();
    for (name, word) in [
        ("state_6.sqlite", "cannot read state in the format 6"),
        ("later_1.sqlite", "does not know the store later"),
    ] {
        fs::write(data.join(name), "").unwrap();
        let (code, out) = node.ask(&BACK);
        assert!(code == 1 && out.contains(word), "{out}");
        fs::remove_file(data.join(name)).unwrap();
    }
    // The account of a service has data of its own, and so has the web server of the node.
    for home in ["service-home", r"Ragon\web"] {
        let monitor = node
            .base()
            .join(home)
            .join(r".local\share\dreamference\monitor\node");
        fs::create_dir_all(&monitor).unwrap();
        fs::write(monitor.join("later.sqlite"), "").unwrap();
        let (code, out) = node.ask(&BACK);
        assert!(code == 1 && out.contains("monitor/later"), "{home}: {out}");
        fs::remove_file(monitor.join("later.sqlite")).unwrap();
    }
    assert_eq!(node.runs(), [(NODE, NEW), (SEARCH, NEW)]);
    fs::write(data.join("state_5.sqlite"), "").unwrap();
    assert_eq!(node.ask(&BACK).0, 0);
}

#[test]
fn an_interrupted_rollback_starts_what_it_had_stopped() {
    let node = Node::new();
    let record = node.record();
    // Loss of power after the stop: the record is held, and one service had not run before.
    for name in [NODE, SEARCH] {
        node.manager.stop(name).unwrap();
    }
    let services = node.layout().state.join("services");
    fs::write(services.join("stopped.json"), format!("[\"{NODE}\"]")).unwrap();
    fs::write(services.join("admitted"), OLD).unwrap();
    node.write(&Record {
        state: State::Checking,
        operation: Some(Operation::Rollback),
        target: record.previous.clone(),
        ..record
    });
    // The admission of a program that is gone admits nothing.
    node.manager.start(NODE).unwrap();
    node.until(|| node.manager.running(NODE) == Ok(Running::Failed));
    assert!(node.runs().is_empty());

    assert_eq!(node.ask(&["--resume"]).0, 0);
    assert_eq!(node.record().installed.version, OLD);
    assert_eq!(node.runs(), [(NODE, OLD)]);
}

/// The real service manager, boot job and folders, and the real `ragon-rescue`. It needs an administrator
/// and a machine without Ragon, so it runs only on request: windows.yml has it in its job
/// `supervisor-drills`.
#[test]
#[ignore = "makes services and a boot job: needs an administrator on a machine kept for tests"]
fn the_real_service_manager_updates_and_goes_back() {
    let folders = Folders::here().unwrap();
    assert!(!folders.state.exists(), "update rollback is set up here");
    let id = std::process::id();
    let base = std::env::var_os("ProgramData").map(PathBuf::from).unwrap();
    let base = base.join(format!("ragon-rollback-drill-{id}"));
    let node = format!("ragon-rollback-drill-node-{id}");
    let search = format!("ragon-rollback-drill-search-{id}");
    let names = [&*node, &*search];
    let _gone = Gone(&folders, &base, &names);
    let place = installed(&base);
    fs::copy(
        env!("CARGO_BIN_EXE_ragon-rescue"),
        base.join(r"client\ragon-rescue.exe"),
    )
    .unwrap();
    let ragon = base.join(r"Ragon\current\bin\ragon.exe");
    let (ragon, jobs) = (ragon.display(), base.join("jobs"));
    let jobs = jobs.display();
    for (name, args) in [
        (
            &node,
            format!("server run --service --jobs-dir \"{jobs}\" -- engine"),
        ),
        (&search, "search --service".into()),
    ] {
        let line = format!("\"{ragon}\" {args}");
        powershell(&format!(
            "New-Service -Name '{name}' -BinaryPathName '{line}' -StartupType Manual | Out-Null"
        ));
        let account = format!("NT SERVICE\\{name}");
        sc(&["config", name, "obj=", &account]);
        let allowed = Command::new(system("icacls.exe"))
            .arg(&base)
            .args(["/grant", &format!("{account}:(OI)(CI)M")])
            .output();
        assert!(allowed.unwrap().status.success());
    }
    let layout = Layout {
        reserve_bytes: 0,
        ..place.layout(&folders)
    };
    let machine = || Machine {
        patience: Duration::from_secs(60),
        ..Machine::new(&folders, &place)
    };
    machine().prepare_rescue(&layout).unwrap();
    write_record(&layout, &base);
    machine().guard_starts(true).unwrap();
    machine().guards().unwrap();
    let service = |version: &'static str| vec![(NODE, version)];
    // The other service was never started, and stays so.
    sc(&["start", &node]);
    until(&base, || runs(&base) == service(NEW));

    // The release brings a `ragon-rescue` of its own that starts too: a byte after the end of a program
    // changes nothing in it. The guarded services start through it from then on.
    let mut rescue = fs::read(env!("CARGO_BIN_EXE_ragon-rescue")).unwrap();
    rescue.push(0);
    let done = update(
        &mut Engine {
            layout: &layout,
            host: &mut machine(),
            enabled: true,
        },
        NEXT,
        Some(&rescue),
    );
    assert_eq!(done, Ok(Outcome::Done));
    assert!(fs::read(folders.rescue()).unwrap() == rescue);
    assert_eq!(runs(&base), service(NEXT));
    assert_eq!((state(&node).0, state(&search).0), (4, 1));

    // The new version dies, and nobody starts it again.
    powershell(&format!("Stop-Process -Force -Id {}", state(&node).1));
    wait_for(|| state(&node).0 == 1);
    let rescue = |args: &[&str]| {
        let done = Command::new(folders.rescue()).args(args).output().unwrap();
        println!("{args:?}: {done:?}");
        printed(&done)
    };
    let (code, out) = rescue(&["--rollback", "--check", "--json"]);
    let plan: serde_json::Value = serde_json::from_str(&out).unwrap_or_default();
    assert_eq!((code, &plan["possible"]), (Some(0), &true.into()), "{out}");
    assert_eq!(plan["stops"], serde_json::json!([node]));
    assert_eq!(rescue(&BACK).0, Some(0));
    assert_eq!(runs(&base), service(NEW));
    assert_eq!((state(&node).0, state(&search).0), (4, 1));
    let record = Record::read(&layout).unwrap().unwrap();
    assert_eq!(
        (record.state, &*record.installed.version),
        (State::Stable, NEW)
    );

    // The service manager stops and starts that version from now on.
    sc(&["stop", &node]);
    until(&base, || runs(&base).is_empty());
    sc(&["start", &node]);
    until(&base, || runs(&base) == service(NEW));
}
