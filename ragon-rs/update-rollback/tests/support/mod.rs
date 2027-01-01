//! A test install: real files, real record, a stand-in for the services, images and stores.
#![allow(dead_code)]

use ragon_update_rollback::*;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Command;

pub const N: &str = "0.9.12";
pub const N1: &str = "0.9.13";
pub const N2: &str = "0.9.14";

/// A state, and what happens while a record with it is written.
pub type Meanwhile = (State, fn(&mut Machine));

pub struct Machine {
    pub root: PathBuf,
    pub layout: Layout,
    pub programs: Vec<String>,
    /// Free bytes by path prefix; everything else has plenty.
    pub free: BTreeMap<PathBuf, u64>,
    pub images: BTreeSet<String>,
    /// How the containers run now, if not as the generation says.
    pub containers: Option<Launch>,
    pub stores: std::result::Result<BTreeMap<String, Vec<String>>, String>,
    /// What the version that is set up says that it reads.
    pub reads: BTreeMap<String, Vec<String>>,
    /// The format of `accounts.db` once the services have stopped, if it changes until then.
    pub store_after_stop: Option<String>,
    pub stop_error: Option<String>,
    /// A file that is damaged once the services have stopped, when everything was looked at already.
    pub damaged_after_stop: Option<PathBuf>,
    pub job: Option<String>,
    pub guards: std::result::Result<(), String>,
    /// Whether every start asks the record, and whether the old paths are closed.
    pub guarded: bool,
    pub closed: bool,
    /// Why the firewall takes no rule.
    pub no_rules: Option<String>,
    pub fence: std::result::Result<(), String>,
    pub can_set_up: std::result::Result<(), String>,
    /// How the path ends that somebody other than an administrator can write.
    pub theirs: Option<&'static str>,
    pub boots: u32,
    /// The boot cannot be told from another one.
    pub nameless: bool,
    /// The clock that people see, in seconds. It can be set.
    pub now: Option<u64>,
    /// The clock that counts suspend and that nobody can set, in milliseconds since the last start.
    pub elapsed: Option<u64>,
    /// What happens while a record with this state is written.
    pub meanwhile: Option<Meanwhile>,
    /// What happens just before the copy is checked.
    pub before_check: Option<fn(&Self)>,
    /// The versions run without a model.
    pub no_model: bool,
    pub sick: BTreeSet<String>,
    pub running: Option<String>,
    pub open: bool,
    pub alerts: Vec<String>,
    pub log: Vec<String>,
    /// What gives the containers back after an undo.
    pub containers_left: Result<()>,
    /// How many times the containers of a version cannot be written down.
    pub no_hand_over: u32,
    /// Lose power at this effect: 0 before the first one, 1 after it, 2 before the second one...
    pub crash_at: Option<usize>,
    pub effects: usize,
}

fn id_of(generation: &Path) -> String {
    generation.file_name().unwrap().to_str().unwrap().into()
}

pub fn release(version: &str) -> Launch {
    Launch {
        images: BTreeMap::from([("engine".into(), format!("sha256:engine-{version}"))]),
        models: Vec::new(),
        arguments: vec!["--version-under-test".into(), version.into()],
    }
}

pub fn stores() -> BTreeMap<String, Vec<String>> {
    let mut stores = ragon_update_rollback::known_stores();
    stores.insert("accounts.db".into(), vec!["7".into()]);
    stores
}

impl Machine {
    /// Version N, installed at the old paths and set up for rollback by the product.
    pub fn new(root: &Path) -> Self {
        let mut machine = Self::before_set_up(root);
        machine.set_up();
        machine
    }

    /// Version N, installed at the old paths.
    pub fn before_set_up(root: &Path) -> Self {
        let mut machine = Self::open_at(root);
        for old in &machine.layout.old {
            fs::create_dir_all(old.path.parent().unwrap()).unwrap();
        }
        machine.install_old(N);
        machine
    }

    fn install_old(&mut self, version: &str) {
        let source = self.unpack(version);
        for old in &self.layout.old {
            copy_tree(&source.join(&old.name), &old.path);
        }
        self.install_programs(version);
    }

    /// Write the programs of `version` at the old paths.
    pub fn install_programs(&mut self, version: &str) {
        fs::write(self.root.join("bridge.json"), format!("version {version}")).unwrap();
        for name in &self.programs {
            write_program(&self.old_program(name), name, version);
        }
        self.boot();
    }

    pub fn set_up(&mut self) {
        assert_eq!(self.adopt(true), Ok(Outcome::Restart));
        self.restart();
        assert_eq!(self.resume(), Ok(Outcome::Adopted));
        self.log.clear();
        self.restart();
    }

    pub fn adopt(&mut self, enabled: bool) -> Result<Outcome> {
        let launch = self.launch(N);
        let (layout, reads) = (self.layout.clone(), self.reads.clone());
        Engine {
            layout: &layout,
            host: self,
            enabled,
        }
        .adopt(&Adopt {
            id: N,
            version: N,
            launch,
            stores: reads,
            asked_by: "test",
        })
    }

    /// The set-up command, with a person's answer or without a terminal.
    pub fn set_up_command(&mut self, enabled: bool, answer: Option<&str>) -> (i32, String) {
        let launch = self.launch(N);
        let layout = self.layout.clone();
        let mut out = Vec::new();
        let mut io = cli::Io {
            input: &mut io::Cursor::new(answer.unwrap_or("").to_owned()),
            out: &mut out,
            terminal: answer.is_some(),
        };
        let adopt = Adopt {
            id: N,
            version: N,
            launch,
            stores: self.reads.clone(),
            asked_by: "test",
        };
        let mut engine = Engine {
            layout: &layout,
            host: self,
            enabled,
        };
        let code = set_up(&mut engine, &adopt, &mut io);
        (code, String::from_utf8(out).unwrap())
    }

    /// The machine that is already in `root`: three old paths, side by side.
    pub fn open_at(root: &Path) -> Self {
        let old = root.join("old");
        let old = ["ragon", "ragon-web", "venv"].map(|name| Old::new(old.join(name), name));
        let layout = Layout {
            generations: root.join("generations"),
            state: root.join("state"),
            install_lock: root.join(".install.lock"),
            reserve_bytes: 1 << 20,
            old: old.into(),
        };
        Self::with_layout(root, layout, &["ragon", "ragon-web", "venv/bin/python3"])
    }

    /// `programs` are the files of a version, by their names in a generation.
    pub fn with_layout(root: &Path, layout: Layout, programs: &[&str]) -> Self {
        // What survives a restart is read back from the disk, as on a real machine.
        let on = |name: &str| root.join(name).exists();
        Self {
            root: root.into(),
            guarded: on("guarded"),
            closed: on("closed"),
            no_rules: None,
            layout,
            programs: programs.iter().map(|name| (*name).into()).collect(),
            free: BTreeMap::new(),
            containers: None,
            images: [N, N1, N2]
                .map(|version| format!("sha256:engine-{version}"))
                .into(),
            stores: Ok(BTreeMap::from([("accounts.db".into(), vec!["7".into()])])),
            reads: stores(),
            store_after_stop: None,
            stop_error: None,
            damaged_after_stop: None,
            job: None,
            guards: Ok(()),
            fence: Ok(()),
            can_set_up: Ok(()),
            theirs: None,
            boots: fs::read_to_string(root.join("boots")).map_or(1, |boots| boots.parse().unwrap()),
            nameless: false,
            now: Some(1_000_000),
            elapsed: Some(40_000),
            meanwhile: None,
            before_check: None,
            no_model: false,
            sick: BTreeSet::new(),
            running: None,
            open: false,
            alerts: Vec::new(),
            log: Vec::new(),
            no_hand_over: 0,
            containers_left: Ok(()),
            crash_at: None,
            effects: 0,
        }
    }

    pub fn restart(&mut self) {
        self.boot();
    }

    /// Time goes by, on both clocks.
    pub fn pass(&mut self, ms: u64) {
        self.now = self.now.map(|now| now + ms / 1000);
        self.elapsed = self.elapsed.map(|elapsed| elapsed + ms);
    }

    /// `ms` milliseconds after the installed version was committed, on both clocks.
    pub fn at_age(&mut self, ms: u64) {
        let record = self.record();
        self.now = Some(record.activated + ms / 1000);
        self.elapsed = Some(record.since.unwrap().ms + ms);
    }

    /// An updater from before rollback, which knows no record and stops after `files` files. As the
    /// real one, it writes some parts outside its lock.
    pub fn old_updater(&self, version: &str, files: usize) -> io::Result<()> {
        if self.closed {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        for name in self.programs.iter().take(files) {
            write_program(&self.old_program(name), name, version);
        }
        Ok(())
    }

    /// The same, but it had the files open before the paths were closed, so that does not stop it.
    pub fn surviving_writer(&mut self, version: &str, files: usize) {
        let closed = std::mem::replace(&mut self.closed, false);
        self.old_updater(version, files).unwrap();
        self.closed = closed;
    }

    /// Where a program was before the first generation.
    pub fn old_program(&self, name: &str) -> PathBuf {
        let (part, file) = name.split_once('/').unwrap_or((name, ""));
        let old = self.layout.old.iter().find(|old| old.name == part);
        let path = &old.unwrap().path;
        if file.is_empty() {
            path.clone()
        } else {
            path.join(file)
        }
    }

    /// The version of every program at the old paths.
    pub fn old_versions(&self) -> Vec<String> {
        self.programs
            .iter()
            .map(|name| version_of(&self.old_program(name)).unwrap())
            .collect()
    }

    pub fn launch(&self, version: &str) -> Launch {
        let snapshot = self.root.join("models").join(version);
        fs::create_dir_all(&snapshot).unwrap();
        fs::write(
            self.root.join("models").join(format!("blob-{version}")),
            version,
        )
        .unwrap();
        #[cfg(unix)]
        let _ = std::os::unix::fs::symlink(format!("../blob-{version}"), snapshot.join("weights"));
        #[cfg(windows)]
        fs::write(snapshot.join("weights"), version).unwrap();
        let model = Model {
            name: "main".into(),
            revision: version.into(),
            snapshot,
        };
        Launch {
            models: vec![model],
            ..release(version)
        }
    }

    /// A small release: a launcher, a sibling program and a Python environment.
    pub fn unpack(&self, version: &str) -> PathBuf {
        let source = self.root.join("unpacked").join(version);
        for name in &self.programs {
            write_program(&source.join(name), name, version);
        }
        #[cfg(unix)]
        if source.join("venv").exists() {
            let _ = std::os::unix::fs::symlink("python3", source.join("venv/bin/python"));
        }
        source
    }

    pub fn update(&mut self, enabled: bool, version: &str) -> Result<Outcome> {
        let service = self.root.join(format!("new-in-{version}.service"));
        self.update_with_service(enabled, version, service)
    }

    pub fn update_with_service(
        &mut self,
        enabled: bool,
        version: &str,
        service: PathBuf,
    ) -> Result<Outcome> {
        let source = self.unpack(version);
        let launch = self.launch(version);
        let bridge = self.root.join("bridge.json");
        let layout = self.layout.clone();
        Engine {
            layout: &layout,
            host: self,
            enabled,
        }
        .update(&Update {
            id: version,
            version,
            source: &source,
            launch,
            stores: stores(),
            changes: vec![
                Change {
                    path: bridge,
                    content: Some(format!("version {version}").into()),
                },
                Change {
                    path: service,
                    content: Some("unit".into()),
                },
            ],
            asked_by: "test",
        })
    }

    pub fn rollback(&mut self) -> Result<Outcome> {
        let layout = self.layout.clone();
        let mut engine = Engine {
            layout: &layout,
            host: self,
            enabled: true,
        };
        let plan = engine.plan()?;
        engine.rollback(&plan, "test")
    }

    /// What the watchdog asks for the installed version.
    pub fn watchdog(&mut self, enabled: bool) -> Result<Outcome> {
        let update = self.record().installed.number().unwrap();
        self.watchdog_for(update, enabled)
    }

    pub fn watchdog_for(&mut self, update: u64, enabled: bool) -> Result<Outcome> {
        let layout = self.layout.clone();
        Engine {
            layout: &layout,
            host: self,
            enabled,
        }
        .rollback_for_watchdog(update)
    }

    pub fn resume(&mut self) -> Result<Outcome> {
        let layout = self.layout.clone();
        Engine {
            layout: &layout,
            host: self,
            enabled: true,
        }
        .resume()
    }

    pub fn cli(&mut self, enabled: bool, args: &[&str], answer: Option<&str>) -> (i32, String) {
        let layout = self.layout.clone();
        let mut input = io::Cursor::new(answer.unwrap_or("").to_owned());
        let mut out = Vec::new();
        let mut io = cli::Io {
            input: &mut input,
            out: &mut out,
            terminal: answer.is_some(),
        };
        let code = cli::run(
            args,
            &mut Engine {
                layout: &layout,
                host: self,
                enabled,
            },
            "test",
            &mut io,
        );
        (code, String::from_utf8(out).unwrap())
    }

    pub fn record(&self) -> Record {
        Record::read(&self.layout).unwrap().unwrap()
    }

    /// The programs of one version: services do not start with a launcher of one and a runtime of
    /// another.
    fn whole(&self, path: impl Fn(&str) -> PathBuf) -> Option<String> {
        let mut found = self
            .programs
            .iter()
            .map(|name| version_of(&path(name)).ok());
        let first = found.next()??;
        found
            .all(|other| other.as_ref() == Some(&first))
            .then_some(first)
    }

    /// The version at the old paths, if it is a whole one.
    pub fn whole_old(&self) -> Option<String> {
        self.whole(|name| self.old_program(name))
    }

    /// The version in this generation, if it is a whole one.
    pub fn whole_generation(&self, id: &str) -> Option<String> {
        let folder = self.layout.generation(id);
        self.whole(|name| folder.join(name))
    }

    /// Power returns: this is another boot, whatever ran is gone, and the services start through their
    /// entries.
    pub fn boot(&mut self) {
        self.boots += 1;
        fs::write(self.root.join("boots"), self.boots.to_string()).unwrap();
        self.elapsed = Some(40_000);
        self.start_through_entries();
    }

    fn start_through_entries(&mut self) {
        self.running = None;
        self.open = false;
        let entry = if self.guarded {
            entry(&self.layout)
        } else {
            Ok(Entry::Old)
        };
        self.running = match entry {
            Ok(Entry::Old) => self.whole_old(),
            Ok(Entry::Generation(folder)) => self.whole(|name| folder.join(name)),
            Err(_) => None,
        };
        self.open = self.running.is_some();
    }

    /// Every file of the machine with its content, except empty lock files.
    pub fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(folder: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for item in fs::read_dir(folder).unwrap() {
                let path = item.unwrap().path();
                if path.is_symlink() {
                    found.insert(
                        path.clone(),
                        fs::read_link(&path)
                            .unwrap()
                            .into_os_string()
                            .into_encoded_bytes(),
                    );
                } else if path.is_dir() {
                    walk(&path, found);
                } else if path.extension().is_none_or(|extension| extension != "lock") {
                    found.insert(path.clone(), fs::read(&path).unwrap());
                }
            }
        }
        let mut found = BTreeMap::new();
        for folder in [&self.layout.generations, &self.layout.state] {
            walk(folder, &mut found);
        }
        for item in fs::read_dir(&self.root).unwrap() {
            let path = item.unwrap().path();
            let marker = [".install.lock", "guarded", "closed", "boots"];
            if path.is_file() && !marker.iter().any(|name| path.ends_with(name)) {
                found.insert(path.clone(), fs::read(&path).unwrap());
            }
        }
        found
    }

    /// Exactly `version` is installed, runs, is open to work and owns the files outside.
    pub fn assert_installed(&self, version: &str, kept: &[&str]) {
        assert_eq!(self.record().state, State::Stable);
        let Entry::Generation(folder) = entry(&self.layout).unwrap() else {
            panic!("the old paths would be started")
        };
        for name in &self.programs {
            let shown = shown(&folder.join(name)).unwrap();
            assert_eq!(shown, format!("{name} {version}"));
        }
        #[cfg(unix)]
        if folder.join("venv").exists() {
            // A link to `python3`, as in a real environment.
            let shown = shown(&folder.join("venv/bin/python")).unwrap();
            assert_eq!(shown, format!("venv/bin/python3 {version}"));
        }
        assert!(self.old_versions().iter().all(|old| old == N));
        assert_eq!(
            self.running.as_deref(),
            Some(version),
            "log: {:?}",
            self.log
        );
        assert!(self.open, "log: {:?}", self.log);
        assert_eq!(self.firewall(), kept, "log: {:?}", self.log);
        assert_eq!(
            fs::read_to_string(self.root.join("bridge.json")).unwrap(),
            format!("version {version}")
        );
        for other in [N1, N2] {
            let unit = self.root.join(format!("new-in-{other}.service"));
            assert_eq!(unit.exists(), other <= version, "{}", unit.display());
        }
        let mut folders: Vec<_> = fs::read_dir(&self.layout.generations)
            .unwrap()
            .map(|item| item.unwrap().file_name().into_string().unwrap())
            .collect();
        folders.sort();
        assert_eq!(folders, kept);
        assert!(!self.layout.state.join("reserve").exists());
        assert!(self.record().leftovers.is_empty());
    }

    /// The generations that the firewall has rules for.
    pub fn firewall(&self) -> Vec<String> {
        let rules = fs::read_dir(self.root.join("firewall"));
        let mut found: Vec<_> = rules
            .into_iter()
            .flatten()
            .map(|item| id_of(&item.unwrap().path()))
            .collect();
        found.sort();
        found
    }

    fn mark(&self, name: &str, on: bool) {
        let path = self.root.join(name);
        if on {
            fs::write(path, "").unwrap();
        } else {
            let _ = fs::remove_file(path);
        }
    }

    /// What `keep_containers` wrote down.
    fn kept(&self, id: &str) -> Option<Launch> {
        let path = self.layout.state.join("saved").join(id).join("kept");
        Some(serde_json::from_slice(&fs::read(path).ok()?).unwrap())
    }

    fn effect(&mut self, name: &str) {
        if self.crash_at == Some(self.effects) {
            self.crash_at = None;
            panic!("power lost at effect {} ({name})", self.effects);
        }
        self.effects += 1;
    }
}

fn write_program(path: &Path, name: &str, version: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("#!/bin/sh\necho {name} {version}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// Start a program and return its line. Another test that forks at the wrong moment holds a fresh file
/// open for writing.
#[cfg(target_os = "linux")]
fn shown(program: &Path) -> io::Result<String> {
    loop {
        match Command::new(program).output() {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy => {
                std::thread::yield_now()
            }
            result => return Ok(String::from_utf8(result?.stdout).unwrap().trim().into()),
        }
    }
}

/// Windows cannot start the test programs, and macOS inspects each new one for up to a second, so their
/// one command is read.
#[cfg(not(target_os = "linux"))]
fn shown(program: &Path) -> io::Result<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(program)?.permissions().mode();
        assert_eq!(mode & 0o111, 0o111, "{}", program.display());
    }
    let text = fs::read_to_string(program)?;
    let line = text.lines().find_map(|line| line.strip_prefix("echo "));
    Ok(line.unwrap_or_default().into())
}

pub fn version_of(program: &Path) -> io::Result<String> {
    let shown = shown(program)?;
    let version = shown.rsplit(' ').next().filter(|word| !word.is_empty());
    version
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other("the program does not start"))
}

/// Copy a file, or a folder with its links and rights.
pub fn copy_tree(from: &Path, to: &Path) {
    #[cfg(unix)]
    {
        let copied = Command::new("cp").arg("-a").args([from, to]).status();
        assert!(copied.unwrap().success());
    }
    #[cfg(windows)]
    if from.is_dir() {
        fs::create_dir_all(to).unwrap();
        for item in fs::read_dir(from).unwrap() {
            let item = item.unwrap();
            copy_tree(&item.path(), &to.join(item.file_name()));
        }
    } else {
        fs::copy(from, to).unwrap();
    }
}

/// Run `action` and lose power at every effect in turn. After each loss, `check` gets the machine
/// before anything recovered. Returns the number of points tried.
pub fn at_every_point(
    prepare: impl Fn(&Path) -> Machine,
    action: impl Fn(&mut Machine) -> Result<Outcome>,
    check: impl Fn(&mut Machine, usize),
) -> usize {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    for point in 0.. {
        let root = tempfile::tempdir().unwrap();
        let mut machine = prepare(root.path());
        machine.effects = 0;
        machine.crash_at = Some(point);
        if catch_unwind(AssertUnwindSafe(|| action(&mut machine))).is_ok() {
            return point;
        }
        check(&mut machine, point);
    }
    unreachable!()
}

impl Host for Machine {
    fn free_space(&self, path: &Path) -> io::Result<(String, u64)> {
        let limited = self
            .free
            .iter()
            .find(|(prefix, _)| path.starts_with(prefix));
        Ok(limited.map_or(("disk".into(), u64::MAX), |(prefix, free)| {
            (prefix.display().to_string(), *free)
        }))
    }
    fn services(&self) -> Vec<String> {
        vec!["ragon-web".into(), "ragon-engine".into()]
    }
    fn model_loads(&self, launch: &Launch) -> bool {
        !self.no_model && !launch.models.is_empty()
    }
    fn needs_administrator(&self) -> bool {
        true
    }
    fn trusted(&self, path: &Path) -> Result<()> {
        match self.theirs {
            Some(name) if path.ends_with(name) => Err(format!("a user can write {name}")),
            _ => Ok(()),
        }
    }
    fn guards(&self) -> Result<()> {
        assert!(self.guarded, "asked before the starts were guarded");
        self.guards.clone()
    }
    fn can_set_up(&self) -> Result<()> {
        self.can_set_up.clone()
    }
    /// `ragon-rescue` is the fixture under examples/ here; tests/rescue.rs has the real one.
    fn prepare_rescue(&mut self, _layout: &Layout) -> Result<()> {
        self.effect("rescue");
        Ok(())
    }
    fn replace_rescue(&mut self, _folder: &Path) -> Result<()> {
        self.effect("replace rescue");
        assert!(self.running.is_none(), "a service still uses the program");
        self.effect("replaced rescue");
        Ok(())
    }
    fn guard_starts(&mut self, on: bool) -> Result<()> {
        self.effect("guard");
        self.mark("guarded", on);
        self.guarded = on;
        self.effect("guarded");
        Ok(())
    }
    fn open_firewall(&mut self, from: Option<&Path>, to: &Path) -> Result<()> {
        self.effect("firewall");
        assert!(self.running.is_some(), "stopped before the rules were made");
        assert!(from.is_none_or(|from| self.firewall().contains(&id_of(from))));
        self.no_rules.clone().map_or(Ok(()), Err)?;
        fs::create_dir_all(self.root.join("firewall").join(id_of(to))).unwrap();
        self.effect("firewall changed");
        Ok(())
    }
    fn close_firewall(&mut self, gone: &[PathBuf], to: Option<&Path>) -> Result<()> {
        self.effect("firewall");
        assert!(to.is_none_or(|to| self.firewall().contains(&id_of(to))));
        for folder in gone {
            let _ = fs::remove_dir(self.root.join("firewall").join(id_of(folder)));
        }
        self.effect("firewall changed");
        Ok(())
    }
    fn left(&mut self) -> Result<()> {
        assert!(!self.layout.record().exists() && !self.guarded);
        self.log.push("left".into());
        self.containers_left.clone()
    }
    fn fence(&mut self, _layout: &Layout, on: bool) -> Result<()> {
        self.effect("fence");
        if on {
            self.fence.clone()?;
        }
        self.mark("closed", on);
        self.closed = on;
        self.effect("fenced");
        Ok(())
    }
    fn fenced(&self, _layout: &Layout) -> Result<()> {
        if self.closed {
            self.fence.clone()
        } else {
            Err("the old paths are open".into())
        }
    }
    fn one_version(&self, folder: &Path, version: &str) -> Result<()> {
        assert!(
            !folder.join("manifest.json").exists(),
            "asked after the copy was sealed"
        );
        if let Some(happens) = self.before_check {
            happens(self);
        }
        match self.whole(|name| folder.join(name)) {
            Some(found) if found == version => Ok(()),
            found => Err(format!(
                "the installed programs are not all of version {version} ({found:?})"
            )),
        }
    }
    fn now(&self) -> Option<u64> {
        self.now
    }
    fn elapsed_ms(&self) -> Option<u64> {
        self.elapsed
    }
    fn boot(&self) -> Result<String> {
        if self.nameless {
            return Err("this boot has no name".into());
        }
        Ok(self.boots.to_string())
    }
    fn image_present(&self, id: &str) -> bool {
        self.images.contains(id)
    }
    fn keep_containers(&mut self, layout: &Layout, generation: &Generation) -> Result<()> {
        self.effect("keep");
        if let Some(launch) = &self.containers {
            let path = layout.state.join("saved").join(&generation.id);
            fs::write(path.join("kept"), serde_json::to_vec(launch).unwrap()).unwrap();
        }
        self.effect("kept");
        Ok(())
    }
    fn kept_launch(&self, layout: &Layout, generation: &Generation) -> Result<Option<Launch>> {
        assert_eq!(layout.state, self.layout.state);
        Ok(self.kept(&generation.id))
    }
    fn stores(&self) -> Result<BTreeMap<String, Vec<String>>> {
        self.stores.clone()
    }
    fn hold(&mut self) -> Result<()> {
        self.effect("hold");
        self.log.push("hold".into());
        self.open = false;
        self.effect("held");
        self.job.clone().map_or(Ok(()), Err)
    }
    fn stop(&mut self) -> Result<()> {
        self.effect("stop");
        self.log.push("stop".into());
        if let Some(error) = &self.stop_error {
            return Err(error.clone());
        }
        self.running = None;
        self.open = false;
        if let (Some(format), Ok(stores)) = (&self.store_after_stop, &mut self.stores) {
            stores.insert("accounts.db".into(), vec![format.clone()]);
        }
        if let Some(path) = self.damaged_after_stop.take() {
            fs::write(path, "damaged").unwrap();
        }
        self.effect("stopped");
        Ok(())
    }
    fn hand_over(&mut self, layout: &Layout, to: &Generation) -> Result<()> {
        self.effect("hand over");
        assert!(self.running.is_none(), "a version runs: {:?}", self.log);
        if self.no_hand_over > 0 {
            self.no_hand_over -= 1;
            return Err("no room for the list".into());
        }
        if let Some(kept) = self.kept(&to.id) {
            assert_eq!(layout.state, self.layout.state);
            self.containers = Some(kept);
        }
        self.effect("handed over");
        Ok(())
    }
    fn start(&mut self, folder: &Path, launch: &Launch) -> Result<()> {
        self.effect("start");
        assert!(
            self.running.is_none(),
            "two versions at once: {:?}",
            self.log
        );
        assert!(
            entry(&self.layout).is_ok_and(|entry| entry == Entry::Generation(folder.into()))
                == (self.record().state == State::Fallback),
            "a guarded entry could start beside the check"
        );
        let version = self
            .whole(|name| folder.join(name))
            .ok_or("its programs are of two versions")?;
        assert_eq!(
            launch.arguments[1], version,
            "the launch record belongs to another version"
        );
        self.log.push(format!("start {version}"));
        self.running = Some(version);
        self.effect("started");
        Ok(())
    }
    fn start_old(&mut self) -> Result<()> {
        self.effect("start old");
        assert!(
            self.running.is_none(),
            "two versions at once: {:?}",
            self.log
        );
        assert_eq!(entry(&self.layout), Ok(Entry::Old));
        let version = self.whole_old().ok_or("its programs are of two versions")?;
        self.log.push(format!("start old {version}"));
        self.running = Some(version);
        self.effect("started old");
        Ok(())
    }
    fn healthy(&mut self) -> bool {
        self.running
            .as_ref()
            .is_some_and(|version| !self.sick.contains(version))
    }
    fn open(&mut self) {
        self.effect("open");
        self.log.push("open".into());
        self.open = self.running.is_some();
        self.effect("opened");
    }
    fn alert(&mut self, message: &str) {
        self.alerts.push(message.into());
    }
    fn write_record(&mut self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        self.effect("record");
        atomic_write(path, bytes)?;
        if path != self.layout.record() {
            self.effect("recorded more");
            return Ok(());
        }
        let state = self.record().state;
        if let Some((_, happens)) = self.meanwhile.filter(|(when, _)| *when == state) {
            happens(self);
        }
        self.effect("recorded");
        Ok(())
    }
}
