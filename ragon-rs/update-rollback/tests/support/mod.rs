//! A test install: real files, real record, a stand-in for the services, images and stores.
#![allow(dead_code)]

use ragon_update_rollback::*;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

pub const N: &str = "0.9.12";
pub const N1: &str = "0.9.13";
pub const N2: &str = "0.9.14";

pub struct Machine {
    pub root: PathBuf,
    pub layout: Layout,
    /// Free bytes by path prefix; everything else has plenty.
    pub free: BTreeMap<PathBuf, u64>,
    pub images: BTreeSet<String>,
    pub stores: std::result::Result<BTreeMap<String, String>, String>,
    /// The format of `accounts.db` once the services have stopped, if it changes until then.
    pub store_after_stop: Option<String>,
    pub job: Option<String>,
    pub guards: std::result::Result<(), String>,
    pub sick: BTreeSet<String>,
    pub running: Option<String>,
    pub open: bool,
    pub alerts: Vec<String>,
    pub log: Vec<String>,
    /// Lose power at this effect: 0 before the first one, 1 after it, 2 before the second one...
    pub crash_at: Option<usize>,
    pub effects: usize,
}

pub fn release(version: &str) -> Launch {
    Launch {
        images: BTreeMap::from([("engine".into(), format!("sha256:engine-{version}"))]),
        models: Vec::new(),
        arguments: vec!["--version-under-test".into(), version.into()],
    }
}

pub fn stores() -> BTreeMap<String, Vec<String>> {
    BTreeMap::from([("accounts.db".into(), vec!["7".into()])])
}

impl Machine {
    /// Version N installed and adopted. The product has no code for this step (R1), so the record is
    /// written by hand.
    pub fn new(root: &Path) -> Self {
        let layout = Layout {
            generations: root.join("generations"),
            state: root.join("state"),
            install_lock: root.join(".install.lock"),
            reserve_bytes: 1 << 20,
        };
        fs::create_dir_all(&layout.generations).unwrap();
        fs::create_dir_all(&layout.state).unwrap();
        fs::write(root.join("bridge.json"), "version 0.9.12").unwrap();
        let mut machine = Self::open_at(root);
        let source = machine.unpack(N);
        let installed = build(&layout, N, N, &source, &machine.launch(N), &stores()).unwrap();
        let record = serde_json::json!({
            "format": FORMAT, "state": "stable", "installed": installed, "previous": null,
            "activated": 0, "operation": null, "target": null, "operation_id": "", "asked_by": "",
            "was_healthy": true, "returning": false, "retries": 0, "result": "", "leftovers": [],
        });
        fs::write(layout.record(), record.to_string()).unwrap();
        machine.boot();
        machine
    }

    /// The machine that is already in `root`.
    pub fn open_at(root: &Path) -> Self {
        Self {
            root: root.into(),
            layout: Layout {
                generations: root.join("generations"),
                state: root.join("state"),
                install_lock: root.join(".install.lock"),
                reserve_bytes: 1 << 20,
            },
            free: BTreeMap::new(),
            images: [N, N1, N2]
                .map(|version| format!("sha256:engine-{version}"))
                .into(),
            stores: Ok(BTreeMap::from([("accounts.db".into(), "7".into())])),
            store_after_stop: None,
            job: None,
            guards: Ok(()),
            sick: BTreeSet::new(),
            running: None,
            open: false,
            alerts: Vec::new(),
            log: Vec::new(),
            crash_at: None,
            effects: 0,
        }
    }

    pub fn launch(&self, version: &str) -> Launch {
        let snapshot = self.root.join("models").join(version);
        fs::create_dir_all(&snapshot).unwrap();
        fs::write(
            self.root.join("models").join(format!("blob-{version}")),
            version,
        )
        .unwrap();
        let _ = std::os::unix::fs::symlink(format!("../blob-{version}"), snapshot.join("weights"));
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
        fs::create_dir_all(source.join("venv/bin")).unwrap();
        for name in ["ragon", "ragon-web", "venv/bin/python3"] {
            let path = source.join(name);
            fs::write(&path, format!("#!/bin/sh\necho {name} {version}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let _ = std::os::unix::fs::symlink("python3", source.join("venv/bin/python"));
        source
    }

    pub fn update(&mut self, enabled: bool, version: &str) -> Result<Outcome> {
        let source = self.unpack(version);
        let launch = self.launch(version);
        let bridge = self.root.join("bridge.json");
        let service = self.root.join(format!("new-in-{version}.service"));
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

    /// Power returns: whatever ran is gone, and the services start through their entries.
    pub fn boot(&mut self) {
        self.running = None;
        self.open = false;
        if let Ok(folder) = entry(&self.layout) {
            self.running = version_of(&folder).ok();
            self.open = self.running.is_some();
        }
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
            if path.is_file() && !path.ends_with(".install.lock") {
                found.insert(path.clone(), fs::read(&path).unwrap());
            }
        }
        found
    }

    /// Exactly `version` is installed, runs, is open to work and owns the files outside.
    pub fn assert_installed(&self, version: &str, kept: &[&str]) {
        assert_eq!(self.record().state, State::Stable);
        let folder = entry(&self.layout).unwrap();
        for name in ["ragon", "ragon-web", "venv/bin/python3", "venv/bin/python"] {
            let shown = run(&folder.join(name)).unwrap();
            // `python` is a link to `python3`, as in a real environment.
            let program = if name.ends_with("python") {
                "venv/bin/python3"
            } else {
                name
            };
            assert_eq!(
                String::from_utf8(shown.stdout).unwrap(),
                format!("{program} {version}\n")
            );
        }
        assert_eq!(
            self.running.as_deref(),
            Some(version),
            "log: {:?}",
            self.log
        );
        assert!(self.open, "log: {:?}", self.log);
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

    fn effect(&mut self, name: &str) {
        if self.crash_at == Some(self.effects) {
            self.crash_at = None;
            panic!("power lost at effect {} ({name})", self.effects);
        }
        self.effects += 1;
    }
}

/// Start a program. Another test that forks at the wrong moment holds a fresh file open for writing.
fn run(program: &Path) -> io::Result<Output> {
    loop {
        match Command::new(program).output() {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy => {
                std::thread::yield_now()
            }
            result => return result,
        }
    }
}

pub fn version_of(folder: &Path) -> io::Result<String> {
    let shown = run(&folder.join("ragon"))?;
    let shown = String::from_utf8(shown.stdout).unwrap();
    let version = shown.trim().strip_prefix("ragon ").map(str::to_owned);
    version.ok_or_else(|| io::Error::other("the launcher does not start"))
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
        !launch.models.is_empty()
    }
    fn needs_administrator(&self) -> bool {
        true
    }
    fn guards(&self) -> Result<()> {
        self.guards.clone()
    }
    fn image_present(&self, id: &str) -> bool {
        self.images.contains(id)
    }
    fn stores(&self) -> Result<BTreeMap<String, String>> {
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
        self.running = None;
        self.open = false;
        if let (Some(format), Ok(stores)) = (&self.store_after_stop, &mut self.stores) {
            stores.insert("accounts.db".into(), format.clone());
        }
        self.effect("stopped");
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
            entry(&self.layout).is_err(),
            "a guarded entry could start beside the check"
        );
        let version = version_of(folder).map_err(|error| error.to_string())?;
        assert_eq!(
            launch.arguments[1], version,
            "the launch record belongs to another version"
        );
        self.log.push(format!("start {version}"));
        self.running = Some(version);
        self.effect("started");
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
        atomic_write(path, bytes, 0o644)?;
        self.effect("recorded");
        Ok(())
    }
}
