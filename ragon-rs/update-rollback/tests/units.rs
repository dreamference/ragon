//! The guarded services of Linux (cases B4 and C3, tracker #216), with real unit files, locks and programs
//! on a test install.
#![cfg(target_os = "linux")]

use ragon_update_rollback::machine::{Machine, Place};
use ragon_update_rollback::units::{Runs, UnitFolder, account_of};
use ragon_update_rollback::*;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

const WEB: &str = "ragon-web.service";
const CHECK: &str = "ragon-check.service";
const NIGHT: &str = "ragon-night.service";
const JOB: &str = "ragon-rescue.service";
const CONTAINERS: &str = "ragon-containers.service";
const WATCH: &str = "ragon-containers.path";

thread_local! {
    /// Docker's own folder, for the stand-in of `docker`.
    static DOCKER: RefCell<PathBuf> = RefCell::default();
    /// Whether Docker runs and answers.
    static DOCKER_RUNS: Cell<bool> = const { Cell::new(true) };
    /// How often it started something: every start has a time of its own.
    static STARTS: Cell<u32> = const { Cell::new(0) };
    /// After how many steps the power fails: commands to Docker or systemd, and files that get their name or
    /// lose it. From then on no step changes anything.
    static CRASH: Cell<Option<u32>> = const { Cell::new(None) };
    /// The program is killed at the next policy that Docker changes: before it or after it.
    static KILLED: Cell<Option<Kill>> = const { Cell::new(None) };
    /// The program is killed before Docker does the next command of this name.
    static KILLED_AT: Cell<Option<&'static str>> = const { Cell::new(None) };
    /// The next container is not made: whoever asks for it is stopped before Docker does it.
    static MAKES_NONE: Cell<bool> = const { Cell::new(false) };
    /// The tags that keep an image.
    static TAGS: RefCell<BTreeSet<String>> = RefCell::default();
    /// What was started, by name.
    static STARTED: RefCell<Vec<String>> = RefCell::default();
    /// What happens as soon as Docker has started the next container.
    static MEANWHILE_START: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::default();
    /// The files whose content was flushed to the disk, as they were then.
    static FLUSHED: RefCell<BTreeMap<PathBuf, Vec<u8>>> = RefCell::default();
    /// What another program does before the first check of a file.
    static MEANWHILE: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::default();
}

#[derive(Clone, Copy, PartialEq)]
enum Kill {
    Before,
    After,
}

struct Linux {
    root: tempfile::TempDir,
    folders: Folders,
    place: Place,
}

impl Linux {
    /// A Spark with a client and a Python environment, two services of its own, and one of somebody else.
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap();
        for folder in [
            "home/share/ragon/bin",
            "home/share/venv/bin",
            "home/.local/bin",
            "home/.config/systemd/user",
            "system",
            "packages",
            "docker/containers",
            "state",
            "generations",
        ] {
            fs::create_dir_all(base.join(folder)).unwrap();
        }
        let folders = Folders {
            generations: base.join("generations"),
            state: base.join("state"),
        };
        let client = base.join("home/share/ragon/bin");
        let venv = base.join("home/share/venv");
        script(&client.join("ragon"), "/bin/sh", "old");
        script(&client.join("ragon-rescue"), "/bin/sh", "old");
        // As pip writes one: the interpreter by its full path.
        let python = venv.join("bin/python");
        interpreter(&python, "old");
        fs::write(
            venv.join("bin/ragon-admin"),
            format!("#!{}\n", python.display()),
        )
        .unwrap();
        fs::set_permissions(
            venv.join("bin/ragon-admin"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        symlink(
            venv.join("bin/ragon-admin"),
            base.join("home/.local/bin/ragon-admin"),
        )
        .unwrap();
        let installed = Installed {
            client: Some(client),
            venv: Some(venv),
            ..Installed::default()
        };
        let linux = Self {
            folders,
            place: Place::new(installed, None),
            root,
        };
        let ragon = linux.base().join("home/share/ragon/bin/ragon");
        linux.define(
            WEB,
            &format!(
                "ExecStart={} web serve --name 'a b' --at 100%%\n",
                ragon.display()
            ),
        );
        linux.define(
            CHECK,
            "Type=oneshot\nExecStart=-%h/.local/bin/ragon-admin node check\n",
        );
        // As Night Shift writes its own.
        let venv = linux.base().join("home/share/venv/bin");
        let search = format!("PATH=%h/.local/bin:{}:/usr/bin:/bin", venv.display());
        script(&venv.join("night"), "/bin/sh", "old\" \"$PATH");
        linux.define(
            NIGHT,
            &format!(
                "Environment={search}\nExecStart={}/night run\n",
                venv.display()
            ),
        );
        linux.define("other.service", "ExecStart=/usr/bin/true ragon\n");
        let mut machine = Machine {
            docker: None,
            ..linux.machine()
        };
        machine.prepare_rescue(&linux.layout()).unwrap();
        linux
    }

    fn base(&self) -> PathBuf {
        self.root.path().canonicalize().unwrap()
    }

    fn layout(&self) -> Layout {
        Layout {
            reserve_bytes: 0,
            ..Layout::unix(&self.folders, &self.place.installed)
        }
    }

    fn machine(&self) -> Machine<'_> {
        replaced(&self.base(), Machine::new(&self.folders, &self.place))
    }

    fn unit(&self, name: &str) -> PathBuf {
        self.base().join("home/.config/systemd/user").join(name)
    }

    fn drop_in(&self, name: &str) -> PathBuf {
        self.unit(&format!("{name}.d")).join("zz-ragon-rescue.conf")
    }

    /// A container as Docker writes it down, in a folder named by its id.
    fn container(&self, id: &str, name: &str, policy: &str) -> PathBuf {
        let folder = self.base().join("docker/containers").join(id);
        fs::create_dir_all(&folder).unwrap();
        let config = serde_json::json!({"ID": id, "Name": format!("/{name}"), "RestartCount": 0,
            "HasBeenStartedBefore": true, "HasBeenManuallyStopped": false, "Config": {"Labels": null},
            "State": {"Running": false, "ExitCode": 1, "StartedAt": "2026-12-24T01:00:00.123456789Z"}});
        let (policy, retries) = policy.split_once(':').unwrap_or((policy, "1"));
        let retries = if policy == "on-failure" {
            retries.parse().unwrap()
        } else {
            0
        };
        DOCKER.set(self.base().join("docker"));
        let host = serde_json::json!({"NetworkMode": "host", "RestartPolicy": {"Name": policy, "MaximumRetryCount": retries}});
        fs::write(folder.join("config.v2.json"), config.to_string()).unwrap();
        fs::write(folder.join("hostconfig.json"), host.to_string()).unwrap();
        folder
    }

    /// The restart policy that Docker has written down.
    /// With its names in order: a build together with Codex keeps them as they were written.
    fn policy(&self, id: &str) -> String {
        let host = json(
            &self.base().join("docker/containers").join(id),
            "hostconfig.json",
        );
        let policy = host["RestartPolicy"].as_object().unwrap();
        let ordered: std::collections::BTreeMap<_, _> = policy.iter().collect();
        serde_json::to_string(&ordered).unwrap()
    }

    /// What the containers' service starts now, and what it says. It is the public command, so it finds the
    /// installation by its files.
    fn started(&self) -> (Vec<String>, Result<()>) {
        STARTED.take();
        let mut out = Vec::new();
        let mut io = cli::Io {
            input: &mut std::io::empty(),
            out: &mut out,
            terminal: false,
        };
        let base = self.base();
        let code = rescue::run_on(
            &self.folders,
            |_| Ok(()),
            &|machine| replaced(&base, machine),
            &["--containers"],
            &mut io,
        );
        let said = String::from_utf8(out).unwrap();
        // To start one that runs is nothing to Docker.
        let started: BTreeSet<_> = STARTED.take().into_iter().collect();
        let said = if code == 0 { Ok(()) } else { Err(said) };
        (started.into_iter().collect(), said)
    }

    /// The set-up is undone, as `ragon-rescue` does it.
    fn leave(&self) -> Result<()> {
        self.machine().guard_starts(false)?;
        let _ = fs::remove_file(self.layout().record());
        self.machine().left()
    }

    fn leaves_nothing(&self) {
        for item in fs::read_dir(self.layout().state).unwrap() {
            let name = item.unwrap().file_name().into_string().unwrap();
            let is_lock = name == "containers.lock";
            assert!(is_lock || !name.starts_with("containers."), "{name}");
        }
    }

    /// The next start of the machine, for what is written down.
    fn boots(&self) {
        let undone = self.layout().state.join("containers.undone");
        if !undone.exists() {
            return;
        }
        let mut text: serde_json::Value =
            serde_json::from_slice(&fs::read(&undone).unwrap()).unwrap();
        text["boot"] = "the one before".into();
        fs::write(undone, text.to_string()).unwrap();
    }

    fn define(&self, name: &str, service: &str) {
        fs::write(
            self.unit(name),
            format!("[Unit]\nDescription=x\n\n[Service]\n{service}"),
        )
        .unwrap();
    }

    /// Every file below the units, and what it holds.
    fn files(&self) -> BTreeMap<PathBuf, String> {
        let mut found = BTreeMap::new();
        let mut folders = vec![
            self.unit(""),
            self.base().join("system"),
            self.base().join("packages"),
        ];
        while let Some(folder) = folders.pop() {
            for item in fs::read_dir(folder).unwrap() {
                let path = item.unwrap().path();
                if path.is_dir() {
                    found.insert(path.clone(), String::new());
                    folders.push(path);
                } else {
                    found.insert(path.clone(), fs::read_to_string(path).unwrap());
                }
            }
        }
        found
    }

    fn record(&self, state: State) {
        let layout = self.layout();
        let new = layout.generation("0.9.13");
        fs::create_dir_all(new.join("client")).unwrap();
        fs::create_dir_all(new.join("venv/bin")).unwrap();
        script(&new.join("client/ragon"), "/bin/sh", "new");
        interpreter(&new.join("venv/bin/python"), "new");
        script(&new.join("venv/bin/night"), "/bin/sh", "new\" \"$PATH");
        // The copy of a script still names the old interpreter.
        fs::copy(
            self.base().join("home/share/venv/bin/ragon-admin"),
            new.join("venv/bin/ragon-admin"),
        )
        .unwrap();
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
            tried: None,
            copy: FirstCopy::Sealed,
            prepared: false,
            watchdog: None,
        };
        atomic_write(&layout.record(), &serde_json::to_vec(&record).unwrap()).unwrap();
    }

    /// The command line that systemd runs for this service, by its own rule: the last one counts.
    fn command_line(&self, name: &str) -> String {
        let read = |path: PathBuf| fs::read_to_string(path).unwrap_or_default();
        let text = format!("{}\n{}", read(self.unit(name)), read(self.drop_in(name)));
        let last = text
            .lines()
            .filter_map(|line| line.strip_prefix("ExecStart="))
            .next_back();
        last.unwrap().trim_start_matches('-').into()
    }

    /// What systemd starts for this service now, with the fixture in the place of `ragon-rescue`.
    fn command(&self, name: &str) -> Command {
        let line = self.command_line(name);
        let line = line.replace("%h", self.base().join("home").to_str().unwrap());
        let line = line.replace("%%", "%");
        let rescue = format!("\"{}\"", self.folders.rescue().display());
        let line = match line.strip_prefix(&rescue) {
            Some(rest) => format!(
                "'{}' '{}'{rest}",
                fixture().display(),
                self.base().display()
            ),
            None => line,
        };
        // A shell splits these lines as systemd does.
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", &format!("exec {line}")])
            .stdin(Stdio::null());
        if let Some(search) = fs::read_to_string(self.unit(name))
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("Environment=PATH="))
        {
            command.env("PATH", search);
        }
        command
    }

    fn start(&self, name: &str) -> (Option<i32>, String) {
        printed(&self.command(name).output().unwrap())
    }
}

/// The machine with the services and the Docker of the test.
fn replaced<'a>(base: &Path, machine: Machine<'a>) -> Machine<'a> {
    let mut account = account_of(base).unwrap();
    account.home = base.join("home");
    let own = account.home.join(".config/systemd/user");
    let system = UnitFolder {
        units: base.join("system"),
        drop_ins: base.join("system"),
        home: "/root".into(),
        runs: Runs::System,
    };
    Machine {
        trusted: |_| Ok(()),
        units: vec![
            system.clone(),
            UnitFolder {
                units: base.join("packages"),
                ..system
            },
            UnitFolder {
                units: own.clone(),
                drop_ins: own,
                home: account.home.clone(),
                runs: Runs::Account(account),
            },
        ],
        tool: systemctl,
        docker: Some(base.join("docker")),
        docker_tool: docker,
        ..machine
    }
}

/// Whether there is still power for one more step.
fn step() -> bool {
    match CRASH.get() {
        Some(0) => false,
        left => {
            CRASH.set(left.map(|left| left - 1));
            true
        }
    }
}

fn may_crash() {
    assert!(step(), "power lost");
}

/// In the place of the function of the C library, which `std` calls: fails when the power has failed.
/// A file that is not there does not count.
///
/// # Safety
/// As `unlink` of the C library.
#[unsafe(no_mangle)]
unsafe extern "C" fn unlink(path: *const libc::c_char) -> libc::c_int {
    unsafe {
        let there = libc::faccessat(libc::AT_FDCWD, path, libc::F_OK, libc::AT_SYMLINK_NOFOLLOW);
        if there == 0 && !step() {
            *libc::__errno_location() = libc::EIO;
            return -1;
        }
        libc::unlinkat(libc::AT_FDCWD, path, 0)
    }
}

/// The same.
///
/// # Safety
/// As `rename` of the C library.
#[unsafe(no_mangle)]
unsafe extern "C" fn rename(from: *const libc::c_char, to: *const libc::c_char) -> libc::c_int {
    unsafe {
        if !step() {
            *libc::__errno_location() = libc::EIO;
            return -1;
        }
        libc::renameat(libc::AT_FDCWD, from, libc::AT_FDCWD, to)
    }
}

/// The same place: remembers what is on the disk from then on.
///
/// # Safety
/// As `fsync` of the C library.
#[unsafe(no_mangle)]
unsafe extern "C" fn fsync(file: libc::c_int) -> libc::c_int {
    if let Ok(path) = fs::read_link(format!("/proc/self/fd/{file}"))
        && path.is_file()
        && let Ok(bytes) = fs::read(&path)
    {
        FLUSHED.with_borrow_mut(|flushed| flushed.insert(path, bytes));
    }
    unsafe { libc::syscall(libc::SYS_fsync, file) as libc::c_int }
}

fn systemctl(args: &[&str]) -> Result<String> {
    may_crash();
    match args {
        ["enable" | "disable", JOB | CONTAINERS] | ["enable" | "disable", WATCH, "--now"] => {
            Ok(String::new())
        }
        ["is-enabled", JOB | CONTAINERS | WATCH] => Ok("enabled\n".into()),
        ["is-active", "docker.service"] if DOCKER_RUNS.get() => Ok("active\n".into()),
        _ => Err(format!("systemctl {args:?}")),
    }
}

fn json(folder: &Path, name: &str) -> serde_json::Value {
    serde_json::from_slice(&fs::read(folder.join(name)).unwrap()).unwrap()
}

fn change(folder: &Path, name: &str, change: impl FnOnce(&mut serde_json::Value)) {
    let mut text = json(folder, name);
    change(&mut text);
    fs::write(folder.join(name), text.to_string()).unwrap();
}

/// Docker, as far as its own folder shows it.
fn docker(args: &[&str]) -> Result<String> {
    may_crash();
    if !DOCKER_RUNS.get() {
        return Err("Cannot connect to the Docker daemon".into());
    }
    if KILLED_AT.get() == Some(args[0]) {
        KILLED_AT.set(None);
        panic!("killed");
    }
    let folder = |id: &str| DOCKER.with_borrow(|docker| docker.join("containers").join(id));
    match args {
        ["version"] => {}
        ["update", restart, id] => {
            let restart = restart.strip_prefix("--restart=").unwrap();
            let kill = KILLED.take();
            assert!(kill != Some(Kill::Before), "killed");
            let (name, count) = restart.split_once(':').unwrap_or((restart, "0"));
            change(&folder(id), "hostconfig.json", |host| {
                host["RestartPolicy"] = serde_json::json!({"Name": name, "MaximumRetryCount": count.parse::<u32>().unwrap()});
            });
            assert!(kill.is_none(), "killed");
        }
        ["tag", _, tag] => {
            TAGS.with_borrow_mut(|tags| tags.insert((*tag).into()));
        }
        ["image", "ls", ..] => {
            return Ok(TAGS.with_borrow(|tags| tags.iter().cloned().collect::<Vec<_>>().join("\n")));
        }
        ["image", "rm", tag] => {
            TAGS.with_borrow_mut(|tags| tags.remove(*tag));
        }
        ["image", "inspect", .., image] if *image != "gone" => {}
        ["stop", id] => change(&folder(id), "config.v2.json", |config| {
            config["HasBeenManuallyStopped"] = true.into();
            config["State"]["Running"] = false.into();
        }),
        ["rm", id] => {
            if json(&folder(id), "config.v2.json")["State"]["Running"] == true {
                return Err("container is running: stop the container before removing".into());
            }
            fs::remove_dir_all(folder(id)).unwrap();
        }
        ["volume", "inspect", .., name] if *name != "gone" => {}
        ["make", name, create] => {
            if MAKES_NONE.take() {
                return Err("interrupted".into());
            }
            let id = format!("new-{name}");
            let mut config: serde_json::Value = serde_json::from_str(create).unwrap();
            let host = config["HostConfig"].take();
            let networks = config["NetworkingConfig"]["EndpointsConfig"].take();
            fs::create_dir(folder(&id)).unwrap();
            // A declared volume that nothing is mounted for is a new and empty one.
            let mut mounts = serde_json::json!({});
            for target in config["Volumes"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(target, _)| target)
            {
                mounts[target] = serde_json::json!({"Type": "volume", "Name": "fresh", "Destination": target, "RW": true});
            }
            for mount in host["Mounts"].as_array().into_iter().flatten() {
                let target = mount["Target"].as_str().unwrap();
                mounts[target] = serde_json::json!({"Type": mount["Type"], "Name": mount["Source"],
                    "Destination": target, "RW": mount["ReadOnly"] != true});
            }
            let config = serde_json::json!({"ID": id, "Name": format!("/{name}"), "Image": config["Image"],
                "Config": config, "NetworkSettings": {"Networks": networks}, "MountPoints": mounts,
                "HasBeenStartedBefore": false,
                "State": {"Running": false, "ExitCode": 0, "StartedAt": "0001-01-01T00:00:00Z"}});
            fs::write(folder(&id).join("config.v2.json"), config.to_string()).unwrap();
            fs::write(folder(&id).join("hostconfig.json"), host.to_string()).unwrap();
        }
        ["start", id] => {
            let made = format!("new-{id}");
            let id = if folder(&made).exists() {
                made.as_str()
            } else {
                id
            };
            let config = json(&folder(id), "config.v2.json");
            if config["Image"] == "gone" {
                return Err("No such image".into());
            }
            let count = STARTS.replace(STARTS.get() + 1);
            change(&folder(id), "config.v2.json", |config| {
                config["HasBeenStartedBefore"] = true.into();
                config["HasBeenManuallyStopped"] = false.into();
                config["RestartCount"] = 0.into();
                config["State"] = serde_json::json!({"Running": true, "ExitCode": 0,
                    "StartedAt": format!("2026-12-24T09:{:02}:{:02}.5Z", count / 60, count % 60)});
            });
            let name = config["Name"].to_string();
            STARTED.with_borrow_mut(|started| started.push(name.trim_matches(['"', '/']).into()));
            if let Some(happens) = MEANWHILE_START.take() {
                happens();
            }
        }
        _ => return Err(format!("docker {args:?}")),
    }
    Ok(String::new())
}

/// Prints which version it is and its arguments; with `HOLD` it then runs until it is killed.
fn script(path: &Path, shell: &str, version: &str) {
    let text = format!("#!{shell}\necho {version} \"$@\"\n[ -z \"$HOLD\" ] || exec sleep 600\n");
    // By another program: one that this test has open for writing cannot start while another test forks.
    let written = Command::new("/bin/sh")
        .args(["-c", "printf %s \"$1\" > \"$0\" && chmod 755 \"$0\""])
        .arg(path)
        .arg(text)
        .status();
    assert!(written.unwrap().success());
}

/// Stands for Python: prints its version and the script it was given.
fn interpreter(path: &Path, version: &str) {
    script(path, "/bin/sh", &format!("python-{version}"));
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
    let linux = Linux::new();
    let script = |folder: PathBuf| folder.join("bin/ragon-admin").display().to_string();
    linux.record(State::Adopting);
    linux.machine().guard_starts(true).unwrap();
    linux.machine().guards().unwrap();
    assert!(!linux.drop_in("other.service").exists());
    // The set-up is not finished: the old paths, with their own arguments.
    let web = (Some(0), "old web serve --name a b --at 100%".into());
    assert_eq!(linux.start(WEB), web);
    let (code, old) = linux.start(CHECK);
    assert!(
        code == Some(0)
            && old.starts_with("python-old ")
            && old.ends_with("ragon-admin node check"),
        "{old}"
    );

    linux.record(State::Stable);
    linux.machine().guards().unwrap();
    let new = "new web serve --name a b --at 100%".into();
    assert_eq!(linux.start(WEB), (Some(0), new));
    // The script of the generation still names the old Python, and starts with the new one.
    let kept = script(linux.layout().generation("0.9.13").join("venv"));
    let new = format!("python-new {kept} node check");
    assert_eq!(linux.start(CHECK), (Some(0), new));

    // Its folders are searched for other programs, so they are of the same version.
    let folder =
        |venv: PathBuf| format!("%h/.local/bin:{}:/usr/bin:/bin", venv.join("bin").display());
    let new = folder(linux.layout().generation("0.9.13").join("venv"));
    assert_eq!(linux.start(NIGHT), (Some(0), format!("new {new} run")));
    linux.record(State::Adopting);
    let old = folder(linux.base().join("home/share/venv"));
    assert_eq!(linux.start(NIGHT), (Some(0), format!("old {old} run")));

    // Repair, and no record at all: nothing starts, and one line says so.
    linux.record(State::Repair);
    let (code, why) = linux.start(WEB);
    assert!(
        code == Some(1) && why.contains("needs repair") && why.lines().count() == 1,
        "{why}"
    );
    fs::remove_file(linux.layout().record()).unwrap();
    let (code, why) = linux.start(WEB);
    assert!(
        code == Some(1) && why.contains("record is missing"),
        "{why}"
    );

    // The undo. systemd still has the guarded unit, and that starts the old program again.
    let mut loaded = linux.command(WEB);
    linux.record(State::Leaving);
    linux.machine().guard_starts(false).unwrap();
    fs::remove_file(linux.layout().record()).unwrap();
    assert_eq!(printed(&loaded.output().unwrap()), web);
    assert_eq!(linux.start(WEB), web);
}

#[test]
fn the_undo_leaves_the_units_as_they_were() {
    let linux = Linux::new();
    let own = linux.unit("ragon-check.service.d");
    fs::create_dir(&own).unwrap();
    fs::write(own.join("limits.conf"), "[Service]\nNice=5\n").unwrap();
    let before = linux.files();
    linux.record(State::Adopting);
    for _ in 0..2 {
        linux.machine().guard_starts(true).unwrap();
        linux.machine().guards().unwrap();
        let now = linux.files();
        assert!(
            before
                .iter()
                .all(|(path, text)| now.get(path) == Some(text))
        );
        assert!(now.len() > before.len());
    }
    for _ in 0..2 {
        linux.leave().unwrap();
        linux.boots();
        assert_eq!(linux.started(), (vec![], Ok(())));
        assert_eq!(linux.files(), before);
    }
    // One that was uninstalled meanwhile does not come back.
    linux.machine().guard_starts(true).unwrap();
    fs::remove_file(linux.unit(WEB)).unwrap();
    linux.leave().unwrap();
    linux.boots();
    assert_eq!(linux.started(), (vec![], Ok(())));
    let mut left = before;
    left.remove(&linux.unit(WEB));
    assert_eq!(linux.files(), left);
}

#[test]
fn a_service_holds_its_lock_while_it_runs() {
    let linux = Linux::new();
    linux.record(State::Stable);
    linux.machine().guard_starts(true).unwrap();
    let mut command = linux.command(WEB);
    command.env("HOLD", "1").stdout(Stdio::piped());
    let mut service = Running(command.spawn().unwrap());
    let mut line = String::new();
    BufReader::new(service.0.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(line.starts_with("new web"), "{line}");
    let (code, why) = linux.start(WEB);
    assert!(code == Some(1) && why.contains("runs already"), "{why}");
    assert_eq!(
        linux.start(CHECK).0,
        Some(0),
        "another service, another lock"
    );
    drop(service);
    assert_eq!(linux.start(WEB).0, Some(0));
}

#[test]
fn the_instances_of_a_template_run_side_by_side() {
    let linux = Linux::new();
    linux.record(State::Stable);
    linux.define(
        "ragon-admin-job@.service",
        "ExecStart=%h/.local/bin/ragon-admin admin-exec --job %i\n",
    );
    linux.machine().guard_starts(true).unwrap();
    linux.machine().guards().unwrap();
    let start = || linux.command("ragon-admin-job@.service");
    let mut first = Running(
        start()
            .env("HOLD", "1")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut line = String::new();
    BufReader::new(first.0.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(
        line.starts_with("python-new") && line.ends_with("--job %i\n"),
        "{line}"
    );
    let (code, second) = printed(&start().output().unwrap());
    assert!(code == Some(0) && second == line.trim(), "{second}");
    // An update that wants them to be gone can see that one still runs.
    let lock = linux
        .layout()
        .state
        .join("services/user.ragon-admin-job@.service.lock");
    let lock = fs::File::open(lock).unwrap();
    lock.try_lock().unwrap_err();
    drop(first);
}

#[test]
fn a_missing_changed_or_broken_guard_is_found() {
    let linux = Linux::new();
    linux.record(State::Stable);
    let refusal = || linux.machine().guards().unwrap_err();
    let open = refusal();
    assert!(open.contains("without asking the update record"), "{open}");
    linux.machine().guard_starts(true).unwrap();
    linux.machine().guards().unwrap();
    // An update of the client writes its unit again: the guard stays the last word.
    let unit = fs::read_to_string(linux.unit(WEB)).unwrap();
    fs::write(linux.unit(WEB), &unit).unwrap();
    linux.machine().guards().unwrap();
    // With another command line it is not the one that was guarded.
    fs::write(linux.unit(WEB), unit.replace("serve", "other")).unwrap();
    let why = refusal();
    assert!(why.contains("was changed"), "{why}");
    fs::write(linux.unit(WEB), &unit).unwrap();

    let guard = fs::read_to_string(linux.drop_in(WEB)).unwrap();
    fs::write(linux.drop_in(WEB), guard.replace("--start=", "--status=")).unwrap();
    let why = refusal();
    assert!(why.contains("was changed"), "{why}");
    fs::remove_file(linux.drop_in(WEB)).unwrap();
    let why = refusal();
    assert!(why.contains("without asking the update record"), "{why}");
    fs::write(linux.drop_in(WEB), &guard).unwrap();
    linux.machine().guards().unwrap();

    fs::remove_file(linux.unit(WEB)).unwrap();
    let why = refusal();
    assert!(why.contains("changed or removed"), "{why}");
    fs::write(linux.unit(WEB), &unit).unwrap();
    fs::remove_file(linux.layout().generation("0.9.13").join("client/ragon")).unwrap();
    let why = refusal();
    assert!(why.contains("cannot start"), "{why}");
}

#[test]
fn a_unit_that_no_guard_can_move_stops_the_set_up_before_it_changes_one() {
    let linux = Linux::new();
    linux.record(State::Adopting);
    let ragon = linux.base().join("home/share/ragon/bin/ragon");
    let ragon = ragon.display();
    let refused = |name: &str| {
        let before = linux.files();
        let why = linux.machine().guard_starts(true).unwrap_err();
        assert!(
            why.contains(name) && why.contains("cannot be guarded"),
            "{why}"
        );
        assert_eq!(linux.files(), before);
    };
    for service in [
        format!("ExecStart=/bin/sh -c 'exec {ragon} web'\n"),
        format!("ExecStart={ragon} --bin={ragon}\n"),
        format!("ExecStart=/usr/bin/true\nExecStartPre={ragon} check\n"),
        format!("ExecStart={ragon} a\nExecStart={ragon} b\n"),
        format!("ExecStart={ragon} a ; {ragon} b\n"),
        format!("Environment=RAGON={ragon}\nExecStart=/usr/bin/true\n"),
        format!("Environment=PATH=/bin:--x={ragon}\nExecStart=/usr/bin/true\n"),
    ] {
        linux.define("ragon-odd.service", &service);
        refused("ragon-odd.service");
    }
    fs::remove_file(linux.unit("ragon-odd.service")).unwrap();
    linux.define("ragon@one.service", &format!("ExecStart={ragon} %i\n"));
    refused("ragon@one.service");
    fs::remove_file(linux.unit("ragon@one.service")).unwrap();
    // The drop-in of somebody else counts, as it does for systemd.
    let own = linux.unit("other.service.d");
    fs::create_dir(&own).unwrap();
    fs::write(
        own.join("start.conf"),
        format!("[Service]\nExecStartPre={ragon} check\n"),
    )
    .unwrap();
    refused("other.service");
    fs::write(
        own.join("start.conf"),
        format!("[Service]\nExecStart=\nExecStart={ragon} mine\n"),
    )
    .unwrap();
    linux.machine().guard_starts(true).unwrap();
    assert_eq!(linux.start("other.service"), (Some(0), "old mine".into()));
}

#[test]
fn a_unit_of_a_package_gets_its_guard_where_the_administrator_keeps_them() {
    let linux = Linux::new();
    linux.record(State::Stable);
    let ragon = linux.base().join("home/share/ragon/bin/ragon");
    let unit = format!("[Service]\nExecStart={} node\n", ragon.display());
    fs::write(linux.base().join("packages/ragon-node.service"), &unit).unwrap();
    linux.machine().guard_starts(true).unwrap();
    linux.machine().guards().unwrap();
    let guard = linux
        .base()
        .join("system/ragon-node.service.d/zz-ragon-rescue.conf");
    let text = fs::read_to_string(&guard).unwrap();
    assert!(text.contains(" --start=ragon-node.service -- "), "{text}");
    assert!(!linux.base().join("packages/ragon-node.service.d").exists());
    linux.machine().guard_starts(false).unwrap();
    assert!(!guard.parent().unwrap().exists());
}

/// Case B4: a container with independent restart refuses before the first hold.
#[test]
fn a_container_that_docker_starts_by_itself_refuses() {
    let linux = Linux::new();
    linux.record(State::Stable);
    linux.machine().guard_starts(true).unwrap();
    // Those of others are not looked at, and a policy that starts nothing passes.
    linux.container("a1", "somebody-elses", "always");
    linux.container("a2", "dreamference-matrix", "no");
    linux.container("a3", "dreamference-gmail", "");
    linux.machine().guards().unwrap();

    let engine = linux.container("b1", "dreamference-vllm-8000", "unless-stopped");
    let forge = linux.container("b2", "ragon-forge", "on-failure");
    let why = linux.machine().guards().unwrap_err();
    assert_eq!(
        why,
        "Docker starts these containers by itself, whatever version is installed: \
         dreamference-vllm-8000 (unless-stopped), ragon-forge (on-failure)"
    );
    // `docker update --restart=no`, and a container that was removed.
    linux.container("b1", "dreamference-vllm-8000", "no");
    fs::remove_dir_all(&forge).unwrap();
    linux.machine().guards().unwrap();

    // What cannot be read is not taken for guarded.
    fs::remove_file(engine.join("hostconfig.json")).unwrap();
    assert!(linux.machine().guards().unwrap_err().contains("is missing"));
    fs::write(engine.join("hostconfig.json"), "torn").unwrap();
    assert!(
        linux
            .machine()
            .guards()
            .unwrap_err()
            .contains("hostconfig.json")
    );
    // Docker removes a container's files one by one.
    fs::remove_file(engine.join("config.v2.json")).unwrap();
    linux.machine().guards().unwrap();
    fs::remove_dir_all(linux.base().join("docker")).unwrap();
    assert!(
        linux
            .machine()
            .guards()
            .unwrap_err()
            .contains("docker/containers")
    );
    let without = Machine {
        docker: None,
        ..linux.machine()
    };
    without.guards().unwrap();
}

/// The set-up takes the policy, the undo gives it back, and both can be repeated.
#[test]
fn a_container_keeps_its_policy_in_the_record_and_gets_it_back() {
    let linux = Linux::new();
    linux.record(State::Adopting);
    linux.container("a1", "somebody-elses", "always");
    linux.container("b1", "dreamference-vllm-8000", "unless-stopped");
    linux.container("b2", "ragon-forge", "on-failure");
    linux.container("b3", "dreamference-matrix", "no");
    let policies = || ["a1", "b1", "b2", "b3"].map(|id| linux.policy(id));
    let (before, files) = (policies(), linux.files());

    // Docker does not answer: nothing lost, and the next try goes on.
    DOCKER_RUNS.set(false);
    linux.machine().guard_starts(true).unwrap_err();
    DOCKER_RUNS.set(true);
    for _ in 0..2 {
        linux.machine().guard_starts(true).unwrap();
        linux.machine().guards().unwrap();
    }
    let none = r#"{"MaximumRetryCount":0,"Name":"no"}"#;
    assert_eq!(policies(), [&before[0], none, none, &before[3]]);

    let system = linux.base().join("system");
    let unit = |name: &str| fs::read_to_string(system.join(name)).unwrap();
    let service = unit(CONTAINERS);
    for line in [
        format!(
            "ExecStart=\"{}\" --containers",
            linux.folders.rescue().display()
        ),
        "After=docker.service ragon-rescue.service".into(),
        "WantedBy=multi-user.target docker.service".into(),
    ] {
        assert!(service.lines().any(|found| found == line), "{service}");
    }
    let ask = linux.layout().state.join("containers.ask");
    assert!(unit(WATCH).contains(&format!(
        "PathModified={}\nUnit={CONTAINERS}\n",
        ask.display()
    )));
    for name in ["containers.ask", "containers.stopped"] {
        let mode = fs::metadata(linux.layout().state.join(name))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // Without its service nothing would start them, so nothing goes on.
    let text = unit(WATCH);
    fs::remove_file(system.join(WATCH)).unwrap();
    assert!(linux.machine().guards().unwrap_err().contains(WATCH));
    fs::write(system.join(WATCH), text).unwrap();

    for _ in 0..2 {
        linux.leave().unwrap();
        assert_eq!(policies(), before);
    }
    // Set up and undone again, all in one boot.
    linux.record(State::Adopting);
    linux.machine().guard_starts(true).unwrap();
    assert_eq!(policies(), [&before[0], none, none, &before[3]]);
    linux.leave().unwrap();
    assert_eq!(policies(), before);
    linux.boots();
    assert_eq!(linux.started(), (vec![], Ok(())));
    assert_eq!((policies(), linux.files()), (before, files));
    linux.leaves_nothing();
}

/// Somebody asked for a container while the record was there, and Docker makes it when the undo is over.
/// The service finds it at the latest after the next boot, and only then it goes.
#[test]
fn a_container_that_is_made_during_the_undo_gets_its_policy_too() {
    for guarded in [true, false] {
        let linux = Linux::new();
        linux.record(State::Adopting);
        linux.container("b1", "dreamference-matrix", "always");
        let files = linux.files();
        if guarded {
            linux.machine().guard_starts(true).unwrap();
        } else {
            linux.machine().prepare_rescue(&linux.layout()).unwrap();
        }
        linux.leave().unwrap();
        linux.container("b1", "dreamference-matrix", "no");
        let made = linux.container("c1", "dreamference-searxng", "no");
        change(&made, "config.v2.json", |config| {
            config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "unless-stopped"});
        });
        assert!(linux.base().join("system").join(CONTAINERS).exists());
        // By this file the service finds the installation.
        assert!(linux.layout().state.join("containers.json").exists());
        linux.boots();
        assert_eq!(
            linux.started(),
            (vec!["dreamference-searxng".into()], Ok(()))
        );
        assert!(linux.policy("c1").contains("unless-stopped"));
        // A person has changed this one since the undo.
        assert!(linux.policy("b1").contains("\"no\""));
        assert_eq!(linux.files(), files);
        linux.leaves_nothing();
    }
}

/// The guard against a full memory stops a model behind Docker's back. The undo does not load it again.
#[test]
fn the_undo_keeps_a_container_down_that_the_memory_guard_stopped() {
    let linux = Linux::new();
    linux.record(State::Stable);
    linux.container("b1", "dreamference-vllm-8000", "unless-stopped");
    linux.container("b2", "dreamference-matrix", "unless-stopped");
    linux.machine().guard_starts(true).unwrap();
    fs::write(
        linux.layout().state.join("containers.stopped"),
        "dreamference-vllm-8000 2026-12-24T01:30:00Z\n",
    )
    .unwrap();
    linux.leave().unwrap();
    assert_eq!(STARTED.take(), ["dreamference-matrix"]);
    linux.boots();
    assert_eq!(linux.started(), (vec![], Ok(())));
    // Docker starts nothing with this policy.
    assert!(linux.policy("b1").contains("\"no\""));
    assert!(linux.policy("b2").contains("unless-stopped"));
}

/// The same in the next set-up, also in the same boot: it stays down until somebody starts it.
#[test]
fn a_container_that_the_memory_guard_stopped_stays_down_in_the_next_set_up() {
    for boots in [false, true] {
        let linux = Linux::new();
        linux.record(State::Adopting);
        let killed = linux.container("b1", "dreamference-vllm-8000", "unless-stopped");
        let labelled = linux.container("b2", "dreamference-gate-8000", "no");
        change(&labelled, "config.v2.json", |config| {
            config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "unless-stopped"});
        });
        linux.container("b3", "dreamference-matrix", "always");
        linux.machine().guard_starts(true).unwrap();
        fs::write(
            linux.layout().state.join("containers.stopped"),
            "dreamference-vllm-8000 2026-12-24T01:30:00Z\ndreamference-gate-8000 2026-12-24T01:30:00Z\n",
        )
        .unwrap();
        linux.leave().unwrap();
        // Since the undo this one belongs to the person again, who wants no policy.
        docker(&["update", "--restart=no", "b3"]).unwrap();
        if boots {
            linux.boots();
            linux.started().1.unwrap();
        }
        linux.record(State::Adopting);
        linux.machine().guard_starts(true).unwrap();
        assert_eq!(linux.started(), (vec![], Ok(())));
        // A person starts one, and from then on it is as any other.
        let name = if boots { "b2" } else { "b1" };
        docker(&["start", name]).unwrap();
        assert_eq!(linux.started().0.len(), 1);
        linux.leave().unwrap();
        let folders = [&killed, &labelled];
        let back = folders.map(|folder| {
            json(folder, "hostconfig.json")["RestartPolicy"]["Name"] == "unless-stopped"
        });
        assert_eq!(back, [!boots, boots]);
        assert!(linux.policy("b3").contains("\"no\""));
    }
}

/// One that does not start is not done. The next try starts it, in the same boot.
#[test]
fn the_undo_tries_again_to_start_a_container_that_did_not_start() {
    let linux = Linux::new();
    linux.record(State::Leaving);
    let folder = linux.container("b1", "dreamference-searxng", "unless-stopped");
    linux.container("b2", "dreamference-matrix", "unless-stopped");
    linux.machine().guard_starts(true).unwrap();
    // Its port is taken.
    let image = |now: &'static str| {
        change(&folder, "config.v2.json", |config| {
            config["Image"] = now.into()
        });
    };
    image("gone");
    let why = linux.leave().unwrap_err();
    assert!(why.starts_with("dreamference-searxng "), "{why}");
    assert_eq!(STARTED.take(), ["dreamference-matrix"]);
    // The node monitor still asks for it.
    assert!(linux.layout().state.join("containers.ask").exists());
    image("there");
    assert_eq!(
        linux.started(),
        (vec!["dreamference-searxng".into()], Ok(()))
    );
    assert_eq!(linux.started(), (vec![], Ok(())));
    linux.boots();
    assert_eq!(linux.started(), (vec![], Ok(())));
    linux.leaves_nothing();
}

/// After the undo the policy is Docker's and a person's again, also of a container whose start failed: the
/// next try goes by what it has now.
#[test]
fn a_policy_that_somebody_changes_after_a_failed_start_counts() {
    for (now, is_started) in [("no", false), ("always", true)] {
        let linux = Linux::new();
        linux.record(State::Leaving);
        let folder = linux.container("b1", "dreamference-searxng", "unless-stopped");
        linux.machine().guard_starts(true).unwrap();
        let image = |now: &'static str| {
            change(&folder, "config.v2.json", |config| {
                config["Image"] = now.into()
            });
        };
        image("gone");
        linux.leave().unwrap_err();
        assert!(linux.policy("b1").contains("unless-stopped"));
        // A try that fails once more changes nothing.
        assert!(linux.started().1.is_err());
        docker(&["update", &format!("--restart={now}"), "b1"]).unwrap();
        assert_eq!(linux.started().1.is_err(), is_started);
        image("there");
        let (started, said) = linux.started();
        assert_eq!((!started.is_empty(), said), (is_started, Ok(())));
        assert!(linux.policy("b1").contains(&format!("\"{now}\"")));
        linux.boots();
        assert_eq!(linux.started(), (vec![], Ok(())));
        assert!(linux.policy("b1").contains(&format!("\"{now}\"")));
        linux.leaves_nothing();
    }
}

/// The undo is killed between Docker's change of the policy and its own note of it. If the policy is `no`
/// later, that can be a person's: nothing is started or changed, and the way back is named.
#[test]
fn an_undo_that_is_killed_while_it_gives_a_policy_back_leaves_the_choice_to_the_person() {
    for (taken, starts, set_up) in [
        (true, false, false),
        (true, true, false),
        (true, true, true),
        (false, false, false),
        (false, true, false),
    ] {
        let at = format!("{taken} {starts} {set_up}");
        let linux = Linux::new();
        linux.record(State::Leaving);
        let folder = linux.container("b1", "dreamference-searxng", "on-failure:3");
        linux.container("b2", "dreamference-vllm-8000", "always");
        linux.machine().guard_starts(true).unwrap();
        let image = |now: &'static str| {
            change(&folder, "config.v2.json", |config| {
                config["Image"] = now.into()
            });
        };
        // The port is taken, or it started.
        image(if starts { "there" } else { "gone" });
        KILLED.set(Some(Kill::After));
        let run = std::panic::AssertUnwindSafe(|| linux.leave());
        assert!(std::panic::catch_unwind(run).is_err());
        assert!(KILLED.get().is_none() && linux.policy("b1").contains("on-failure"));
        image("there");
        if !taken {
            // The policy is there, so it has come back. What did not start is started.
            let (started, said) = linux.started();
            assert_eq!(
                started.contains(&"dreamference-searxng".into()),
                !starts,
                "{at}"
            );
            assert_eq!(said, Ok(()));
            assert!(linux.policy("b1").contains("on-failure"));
            continue;
        }
        docker(&["update", "--restart=no", "b1"]).unwrap();
        docker(&["stop", "b1"]).unwrap();
        change(&folder, "config.v2.json", |config| {
            config["HasBeenManuallyStopped"] = false.into();
        });
        if set_up {
            linux.machine().prepare_rescue(&linux.layout()).unwrap();
            linux.record(State::Adopting);
            linux.machine().guard_starts(true).unwrap();
            assert_eq!(
                linux.started(),
                (vec!["dreamference-vllm-8000".into()], Ok(()))
            );
            linux.leave().unwrap();
            assert!(linux.policy("b1").contains("\"no\""));
            continue;
        }
        // Now, once more, and in the next boot, where everything else is given back and the service goes.
        for round in 0..3 {
            let (started, said) = linux.started();
            assert!(!started.contains(&"dreamference-searxng".into()), "{at}");
            assert_eq!(started.len(), usize::from(round == 0), "{at}");
            let why = said.unwrap_err();
            for part in [
                "docker update --restart=on-failure:3 dreamference-searxng",
                "docker start dreamference-searxng",
            ] {
                assert!(why.contains(part), "{why}");
            }
            assert!(linux.policy("b1").contains("\"no\""), "{at}");
            assert!(linux.policy("b2").contains("always"), "{at}");
            if round == 1 {
                linux.boots();
            }
        }
        assert!(!linux.base().join("system").join(CONTAINERS).exists());
        linux.leaves_nothing();
    }
}

/// The undo can stop at any step of its end, also between two files, and be tried again by hand: a container
/// whose policy a person took away stays down and keeps `no`, and so it does in the next set-up.
#[test]
fn a_policy_that_a_person_took_away_stays_away_wherever_the_undo_stops() {
    let mut points = 0;
    for (killed, made) in [(true, false), (true, true), (false, false), (false, true)] {
        for point in 0.. {
            let linux = Linux::new();
            linux.machine().prepare_rescue(&linux.layout()).unwrap();
            linux.record(State::Adopting);
            let policy = if made { "no" } else { "unless-stopped" };
            let folder = linux.container("b1", "dreamference-searxng", policy);
            if made {
                change(&folder, "config.v2.json", |config| {
                    config["Config"]["Labels"] =
                        serde_json::json!({"ragon.restart": "unless-stopped"});
                });
            }
            linux.container("b2", "dreamference-vllm-8000", "always");
            linux.machine().guard_starts(true).unwrap();
            KILLED.set(killed.then_some(Kill::After));
            let run = std::panic::AssertUnwindSafe(|| linux.leave());
            assert_eq!(std::panic::catch_unwind(run).is_err(), killed);
            docker(&["update", "--restart=no", "b1"]).unwrap();
            change(&folder, "config.v2.json", |config| {
                config["State"]["Running"] = false.into();
            });
            let stays = |at: &str| {
                let at = format!("{killed} {made} {point} {at}");
                assert!(linux.policy("b1").contains("\"no\""), "{at}");
                let config = json(&folder, "config.v2.json");
                assert!(config["State"]["Running"] != true, "{at}");
            };

            CRASH.set(Some(point));
            let run = std::panic::AssertUnwindSafe(|| {
                for _ in 0..2 {
                    let said = linux.started().1;
                    assert_eq!(said.is_err(), killed, "{said:?}");
                    stays("before");
                    linux.boots();
                }
            });
            let _ = std::panic::catch_unwind(run);
            // An error can also be the container that is named.
            let finished = CRASH.take() != Some(0);
            stays("stopped");
            for _ in 0..3 {
                let _ = linux.started();
                stays("again");
                linux.boots();
            }
            // The note of the undo can be left, and then nothing finds it.
            assert!(!linux.layout().state.join("containers.json").exists());

            linux.machine().prepare_rescue(&linux.layout()).unwrap();
            linux.record(State::Adopting);
            linux.machine().guard_starts(true).unwrap();
            linux.started().1.unwrap();
            stays("next set-up");
            linux.leave().unwrap();
            stays("next undo");
            linux.boots();
            linux.started().1.unwrap();
            linux.leaves_nothing();
            stays("end");
            points += 1;
            if finished {
                break;
            }
        }
    }
    assert!(points > 40, "{points}");
}

/// A labelled container of an undo that is almost done: only the last run of the service is missing. A person
/// has taken its policy away.
fn before_the_last_run() -> Linux {
    let linux = Linux::new();
    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    linux.record(State::Adopting);
    let folder = linux.container("b1", "dreamference-searxng", "no");
    change(&folder, "config.v2.json", |config| {
        config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "unless-stopped"});
    });
    linux.machine().guard_starts(true).unwrap();
    linux.leave().unwrap();
    docker(&["update", "--restart=no", "b1"]).unwrap();
    change(&folder, "config.v2.json", |config| {
        config["State"]["Running"] = false.into();
    });
    linux.boots();
    linux
}

/// As the real check does for a file that is gone. Before the first one, [`MEANWHILE`] happens.
fn there(path: &Path) -> Result<()> {
    if let Some(run) = MEANWHILE.take() {
        run();
    }
    let found = fs::symlink_metadata(path);
    found.map_or_else(
        |error| Err(format!("{}: {error}", path.display())),
        |_| Ok(()),
    )
}

/// `ragon-rescue --containers` with this check of the files: its exit code and what it says.
fn by_hand(
    linux: &Linux,
    trusted: fn(&Path) -> Result<()>,
    replace: &dyn for<'a> Fn(Machine<'a>) -> Machine<'a>,
) -> (i32, String) {
    STARTED.take();
    let mut out = Vec::new();
    let mut io = cli::Io {
        input: &mut std::io::empty(),
        out: &mut out,
        terminal: false,
    };
    let code = rescue::run_on(&linux.folders, trusted, replace, &["--containers"], &mut io);
    (code, String::from_utf8(out).unwrap())
}

/// A run by hand has found the installation, and then the service finishes the undo before it goes on.
#[test]
fn a_run_that_another_one_overtakes_changes_nothing() {
    let linux = std::rc::Rc::new(before_the_last_run());
    let base = linux.base();
    let service = linux.clone();
    MEANWHILE.set(Some(Box::new(move || {
        assert_eq!(service.started(), (vec![], Ok(())));
        service.leaves_nothing();
    })));
    let said = by_hand(&linux, there, &|machine| replaced(&base, machine));
    assert!(MEANWHILE.take().is_none());
    assert_eq!((said, STARTED.take()), ((0, String::new()), vec![]));
    assert!(linux.policy("b1").contains("\"no\""));
    linux.leaves_nothing();
    // The end of the undo itself does the same without the search.
    linux.machine().start_containers().unwrap();
    assert_eq!(STARTED.take(), Vec::<String>::new());
    assert!(linux.policy("b1").contains("\"no\""));
    linux.leaves_nothing();
}

/// Only a list that is gone means that the undo is over.
#[test]
fn a_list_that_is_there_and_not_trusted_is_an_error() {
    fn not_the_list(path: &Path) -> Result<()> {
        if path.ends_with("containers.json") {
            return Err(format!("{} is open", path.display()));
        }
        there(path)
    }
    let linux = before_the_last_run();
    let base = linux.base();
    let undone = linux.layout().state.join("containers.undone");
    let before = fs::read(&undone).unwrap();
    // Not even the lock is written.
    let lock = linux.layout().state.join("containers.lock");
    fs::write(&lock, "as it was").unwrap();
    let (code, said) = by_hand(&linux, not_the_list, &|machine| replaced(&base, machine));
    assert_eq!(fs::read_to_string(&lock).unwrap(), "as it was");
    assert!(
        code == 1 && said.contains("containers.json is open"),
        "{said}"
    );
    assert_eq!(STARTED.take(), Vec::<String>::new());
    assert!(linux.policy("b1").contains("\"no\""));
    assert_eq!(fs::read(&undone).unwrap(), before);
}

/// Somebody can have put anything at the name of the lock before the folder was closed. It is refused before a
/// byte is written, by each of the runs that take the lock.
#[test]
fn a_lock_that_leads_to_another_file_is_refused_and_that_file_is_kept() {
    fn not_the_list(path: &Path) -> Result<()> {
        if path.ends_with("containers.json") {
            return Err(format!("{} is open", path.display()));
        }
        there(path)
    }
    type Put = fn(&Path, &Path);
    let puts: [Put; 2] = [
        |other, lock| symlink(other, lock).unwrap(),
        |other, lock| fs::hard_link(other, lock).unwrap(),
    ];
    for (which, put) in puts.into_iter().enumerate() {
        let linux = before_the_last_run();
        let (base, layout) = (linux.base(), linux.layout());
        let undone = layout.state.join("containers.undone");
        let before = fs::read(&undone).unwrap();
        let (other, lock) = (base.join("other"), layout.state.join("containers.lock"));
        fs::write(&other, "somebody's work").unwrap();
        fs::remove_file(&lock).unwrap();
        put(&other, &lock);
        let kept = |run: &str| {
            let now = fs::read_to_string(&other).unwrap();
            assert_eq!(now, "somebody's work", "{which} {run}");
            assert_eq!(fs::read(&undone).unwrap(), before, "{which} {run}");
        };
        // The list is somebody's too, or it is ours.
        for trusted in [not_the_list, there] {
            let (code, said) = by_hand(&linux, trusted, &|machine| replaced(&base, machine));
            kept("by hand");
            assert!(
                code == 1 && said.contains("containers.lock"),
                "{which} {said}"
            );
            assert_eq!(STARTED.take(), Vec::<String>::new());
        }
        for (run, said) in [
            ("undo", linux.machine().start_containers()),
            ("prepare", linux.machine().prepare_rescue(&layout)),
            ("guard", linux.machine().guard_starts(true)),
            ("restore", linux.machine().guard_starts(false)),
        ] {
            kept(run);
            let why = said.unwrap_err();
            assert!(why.contains("containers.lock"), "{which} {run}: {why}");
        }
        assert!(linux.policy("b1").contains("\"no\""));
    }
}

/// From the look at the list until the end nobody else gets the lock.
#[test]
fn the_containers_are_locked_from_the_first_look_at_the_list() {
    fn is_held(state: &Path) {
        let lock = fs::File::open(state.join("containers.lock")).unwrap();
        assert!(lock.try_lock().is_err());
    }
    fn held(path: &Path) -> Result<()> {
        if path.is_file() {
            is_held(path.parent().unwrap());
        }
        there(path)
    }
    let linux = before_the_last_run();
    let (base, state) = (linux.base(), linux.layout().state);
    let asked = Cell::new(false);
    fs::write(state.join("containers.lock"), "another run").unwrap();
    let said = by_hand(&linux, held, &|machine| {
        is_held(&state);
        // Whoever waits can name this run.
        let who = fs::read_to_string(state.join("containers.lock")).unwrap();
        assert_eq!(who, std::process::id().to_string());
        asked.set(true);
        replaced(&base, machine)
    });
    assert_eq!((said, asked.get()), ((0, String::new()), true));
    linux.leaves_nothing();
}

/// The service, a try by hand and a set-up wait for each other.
#[test]
fn nothing_touches_the_containers_while_another_run_does() {
    type Run = fn(&Linux);
    let runs: [Run; 4] = [
        |linux| assert_eq!(linux.started(), (vec![], Ok(()))),
        |linux| linux.machine().prepare_rescue(&linux.layout()).unwrap(),
        |linux| linux.machine().guard_starts(true).unwrap(),
        |linux| linux.machine().guard_starts(false).unwrap(),
    ];
    for (which, run) in runs.into_iter().enumerate() {
        let linux = before_the_last_run();
        let state = linux.layout().state;
        let lock = fs::File::open(state.join("containers.lock")).unwrap();
        lock.lock().unwrap();
        let undone = state.join("containers.undone");
        let before = fs::read(&undone).unwrap();
        let (say, done) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            // Here, so that a failure on one side ends the other too.
            let lock = lock;
            let linux = &linux;
            scope.spawn(move || {
                DOCKER.set(linux.base().join("docker"));
                run(linux);
                say.send(()).unwrap();
            });
            let wait = std::time::Duration::from_millis(300);
            assert!(done.recv_timeout(wait).is_err(), "{which}");
            assert_eq!(fs::read(&undone).unwrap(), before, "{which}");
            // The other run ends the undo.
            fs::remove_file(state.join("containers.json")).unwrap();
            fs::remove_file(&undone).unwrap();
            lock.unlock().unwrap();
            done.recv().unwrap();
        });
        assert!(linux.policy("b1").contains("\"no\""), "{which}");
        // A set-up has made again what the other run took away.
        assert_eq!(state.join("containers.json").exists(), which > 0, "{which}");
    }
}

/// The wait has an end. Then the run says who is at work, and nothing goes on without the lock.
#[test]
fn a_run_that_waited_long_enough_names_the_one_at_work() {
    let linux = before_the_last_run();
    let path = linux.layout().state.join("containers.lock");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        std::process::id().to_string()
    );
    let lock = fs::File::open(&path).unwrap();
    lock.lock().unwrap();
    let undone = linux.layout().state.join("containers.undone");
    let before = fs::read(&undone).unwrap();
    let machine = || Machine {
        lock_patience: std::time::Duration::from_millis(100),
        ..linux.machine()
    };
    let layout = linux.layout();
    for said in [
        machine().start_containers(),
        machine().prepare_rescue(&layout),
        machine().guard_starts(true),
        machine().guard_starts(false),
    ] {
        let why = said.unwrap_err();
        assert!(
            why.contains(&format!("(process {})", std::process::id())),
            "{why}"
        );
    }
    assert_eq!(fs::read(&undone).unwrap(), before);
    assert!(linux.policy("b1").contains("\"no\""));
    drop(lock);
    assert_eq!(linux.started(), (vec![], Ok(())));
    linux.leaves_nothing();
}

/// The same for a set-up that comes in the boot of the undo, and stops at any step.
#[test]
fn a_policy_that_a_person_took_away_stays_away_wherever_the_next_set_up_stops() {
    for killed in [false, true] {
        for point in 0.. {
            let linux = Linux::new();
            linux.machine().prepare_rescue(&linux.layout()).unwrap();
            linux.record(State::Adopting);
            linux.container("b1", "dreamference-searxng", "unless-stopped");
            linux.container("b2", "dreamference-vllm-8000", "always");
            linux.machine().guard_starts(true).unwrap();
            KILLED.set(killed.then_some(Kill::After));
            let run = std::panic::AssertUnwindSafe(|| linux.leave());
            assert_eq!(std::panic::catch_unwind(run).is_err(), killed);
            docker(&["update", "--restart=no", "b1"]).unwrap();

            CRASH.set(Some(point));
            let run = std::panic::AssertUnwindSafe(|| {
                linux.machine().prepare_rescue(&linux.layout()).unwrap();
                linux.record(State::Adopting);
                linux.machine().guard_starts(true).unwrap();
            });
            let _ = std::panic::catch_unwind(run);
            let finished = CRASH.take() != Some(0);
            for _ in 0..3 {
                docker_boots(&linux);
                if linux.layout().record().exists() {
                    linux.record(State::Leaving);
                    let _ = linux.leave();
                }
                let _ = linux.started();
                let at = format!("{killed} {point}");
                assert!(linux.policy("b1").contains("\"no\""), "{at}");
                let folder = linux.base().join("docker/containers/b1");
                assert!(
                    json(&folder, "config.v2.json")["State"]["Running"] != true,
                    "{at}"
                );
            }
            assert!(linux.policy("b2").contains("always"), "{killed} {point}");
            if finished {
                assert!(point > 9, "{point}");
                break;
            }
        }
    }
}

/// `no` is not a person's wish for a container that the guard against a full memory stopped, also when that
/// was under a set-up of long ago. Once a person starts it, it is as any other.
#[test]
fn a_stop_by_the_memory_guard_is_no_wish_in_a_later_set_up() {
    let linux = Linux::new();
    linux.record(State::Adopting);
    let folder = linux.container("b1", "dreamference-vllm-8000", "no");
    change(&folder, "config.v2.json", |config| {
        config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "unless-stopped"});
    });
    linux.machine().guard_starts(true).unwrap();
    let stops = linux.layout().state.join("containers.stopped");
    fs::write(stops, "dreamference-vllm-8000 2026-12-24T01:30:00Z\n").unwrap();
    linux.leave().unwrap();
    linux.boots();
    linux.started().1.unwrap();
    assert!(!linux.layout().state.join("containers.json").exists());

    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    linux.record(State::Adopting);
    linux.machine().guard_starts(true).unwrap();
    assert_eq!(linux.started(), (vec![], Ok(())));
    docker(&["start", "b1"]).unwrap();
    linux.leave().unwrap();
    assert!(linux.policy("b1").contains("unless-stopped"));
}

/// The person takes the way back that was named, and all is fine again.
#[test]
fn a_policy_that_is_given_back_by_hand_settles_the_undo() {
    let linux = Linux::new();
    linux.record(State::Leaving);
    linux.container("b1", "dreamference-searxng", "unless-stopped");
    linux.machine().guard_starts(true).unwrap();
    KILLED.set(Some(Kill::After));
    let run = std::panic::AssertUnwindSafe(|| linux.leave());
    assert!(std::panic::catch_unwind(run).is_err());
    docker(&["update", "--restart=no", "b1"]).unwrap();
    assert!(linux.started().1.is_err());
    // It is named beside a container that does not start.
    let other = linux.container("b2", "dreamference-vllm-8000", "always");
    let image = |now: &'static str| {
        change(&other, "config.v2.json", |config| {
            config["Image"] = now.into()
        });
    };
    image("gone");
    let why = linux.started().1.unwrap_err();
    for part in [
        "dreamference-vllm-8000 was not started",
        "dreamference-searxng was left alone",
    ] {
        assert!(why.contains(part), "{why}");
    }
    image("there");
    docker(&["update", "--restart=unless-stopped", "b1"]).unwrap();
    assert_eq!(linux.started().1, Ok(()));
    // From here on it is the person's, as any other.
    docker(&["update", "--restart=no", "b1"]).unwrap();
    assert_eq!(linux.started(), (vec![], Ok(())));
    assert!(linux.policy("b1").contains("\"no\""));
}

/// The start that is still owed is not lost when the set-up comes back in the same boot.
#[test]
fn a_failed_start_of_the_undo_is_tried_by_the_next_set_up_too() {
    let linux = Linux::new();
    linux.record(State::Leaving);
    let folder = linux.container("b1", "dreamference-searxng", "unless-stopped");
    linux.machine().guard_starts(true).unwrap();
    let image = |now: &'static str| {
        change(&folder, "config.v2.json", |config| {
            config["Image"] = now.into()
        });
    };
    image("gone");
    linux.leave().unwrap_err();
    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    linux.record(State::Adopting);
    linux.machine().guard_starts(true).unwrap();
    image("there");
    assert_eq!(
        linux.started(),
        (vec!["dreamference-searxng".into()], Ok(()))
    );
    linux.leave().unwrap();
    assert!(linux.policy("b1").contains("unless-stopped"));
}

/// Docker's own start: everything had ended with the machine, and it goes by the policies.
fn docker_boots(linux: &Linux) {
    for item in fs::read_dir(linux.base().join("docker/containers")).unwrap() {
        let folder = item.unwrap().path();
        let policy = json(&folder, "hostconfig.json")["RestartPolicy"]["Name"].clone();
        let mut starts = false;
        change(&folder, "config.v2.json", |config| {
            if config["State"]["Running"] == true {
                config["State"]["Running"] = false.into();
                config["State"]["ExitCode"] = 255.into();
            }
            starts = policy != "no" && config["HasBeenManuallyStopped"] == false;
        });
        if starts {
            docker(&["start", folder.file_name().unwrap().to_str().unwrap()]).unwrap();
        }
    }
    linux.boots();
}

/// Power fails, or the program is killed, before any command to Docker or systemd: of a set-up, its undo,
/// and both once more in the same boot. A container is made meanwhile each time, as soon as there is a
/// record. In the first boot after that the right ones run, whether Docker or the undo comes first.
#[test]
fn a_set_up_and_its_undo_can_stop_anywhere_and_lose_no_container() {
    let (mut points, mut named) = (0, 0);
    for (docker_first, power) in [(true, true), (false, true), (true, false)] {
        for point in 0.. {
            let linux = Linux::new();
            let folder = |id: &str| linux.base().join("docker/containers").join(id);
            let runs = |id: &str| json(&folder(id), "config.v2.json")["State"]["Running"] == true;
            let make = |id: &str, name: &str, policy: &str| {
                let folder = linux.container(id, name, policy);
                change(&folder, "config.v2.json", |config| {
                    config["State"]["Running"] = true.into();
                    config["State"]["ExitCode"] = 0.into();
                    config["Config"]["Labels"] = if policy == "no" {
                        serde_json::json!({"ragon.restart": "unless-stopped"})
                    } else {
                        serde_json::Value::Null
                    };
                });
            };
            make("b1", "dreamference-matrix", "always");
            make("b2", "dreamference-vllm-8000", "unless-stopped");
            make("b3", "dreamference-searxng", "unless-stopped");
            docker(&["stop", "b3"]).unwrap();
            let (killed, made) = (Cell::new(false), Cell::new(0));
            CRASH.set(Some(point));
            let run = std::panic::AssertUnwindSafe(|| {
                for (id, name) in [("c1", "dreamference-stt"), ("c2", "dreamference-gate-1")] {
                    linux.machine().prepare_rescue(&linux.layout()).unwrap();
                    linux.record(State::Adopting);
                    make(id, name, "no");
                    made.set(made.get() + 1);
                    linux.machine().guard_starts(true).unwrap();
                    if !killed.replace(true) {
                        let stops = linux.layout().state.join("containers.stopped");
                        let line = "dreamference-vllm-8000 2026-12-24T01:30:00Z\n";
                        fs::write(stops, line).unwrap();
                        change(&folder("b2"), "config.v2.json", |config| {
                            config["State"]["Running"] = false.into();
                            config["State"]["ExitCode"] = 137.into();
                        });
                    }
                    linux.record(State::Leaving);
                    linux.leave().unwrap();
                }
            });
            let finished = std::panic::catch_unwind(run).is_ok();
            CRASH.set(None);

            // Stopped between the note and the policy: this one keeps `no` and is named each time.
            let state = linux.layout().state;
            let undone = fs::read(state.join("containers.undone")).unwrap_or("{}".into());
            let undone: serde_json::Value = serde_json::from_slice(&undone).unwrap();
            let policy =
                |id: &str| json(&folder(id), "hostconfig.json")["RestartPolicy"]["Name"].clone();
            let left: Vec<String> = undone["begun"].as_object().map_or(vec![], |begun| {
                let ids = begun.keys().filter(|id| policy(id) == "no");
                ids.cloned().collect()
            });
            named += left.len();
            let left = |id: &str| left.iter().any(|left| left == id);
            let is_named = ["b1", "b2", "b3", "c1", "c2"].into_iter().any(left);
            let ends = |found: bool, said: Result<()>| match is_named && found {
                true => assert!(said.unwrap_err().contains("docker update --restart=")),
                false => said.unwrap(),
            };

            for round in 0..4 {
                if power || round > 0 {
                    docker_boots(&linux);
                }
                if linux.layout().record().exists() {
                    linux.record(State::Leaving);
                    DOCKER_RUNS.set(docker_first);
                    ends(docker_first, linux.leave());
                    DOCKER_RUNS.set(true);
                }
                // Also by hand, when the service is gone.
                if power || round > 0 {
                    ends(state.join("containers.json").exists(), linux.started().1);
                }
                let at = format!("point {point}, round {round}, {docker_first} {power}");
                assert!(left("b1") || runs("b1"), "{at}");
                assert_eq!(runs("b2"), !killed.get(), "{at}");
                assert!(!runs("b3"), "{at}");
                for id in &["c1", "c2"][..made.get()] {
                    assert!(left(id) || runs(id), "{at} {id}");
                }
            }
            let policy = |id: &str, or: &str| {
                let expected = if left(id) { "no" } else { or };
                assert_eq!(policy(id), expected, "point {point} {id}");
            };
            policy("b1", "always");
            let model = if killed.get() { "no" } else { "unless-stopped" };
            policy("b2", model);
            for id in &["b3", "c1", "c2"][..=made.get()] {
                policy(id, "unless-stopped");
            }
            for unit in [CONTAINERS, WATCH] {
                assert!(
                    !linux.base().join("system").join(unit).exists(),
                    "point {point}"
                );
            }
            points += 1;
            if finished {
                break;
            }
        }
    }
    assert!(points > 90 && named > 9, "{points} {named}");
}

/// The stops that lie between two files, where no command is: what the later step would have removed or
/// written is as before it.
#[test]
fn a_stop_between_two_files_loses_no_container_either() {
    // How far the first undo came, and which of its files are still there.
    let ends = [
        (false, &["ask", "tries"][..]),
        (false, &["tries"]),
        (true, &["stopped", "undone", "json"]),
        (true, &["undone", "json"]),
        (true, &["json"]),
    ];
    // The next set-up stops behind the first file, or not at all.
    for (later, left) in ends {
        for stops in [false, true] {
            let linux = Linux::new();
            linux.record(State::Adopting);
            linux.container("b1", "dreamference-matrix", "on-failure:3");
            linux.container("b2", "dreamference-vllm-8000", "unless-stopped");
            let made = linux.container("c1", "dreamference-stt", "no");
            change(&made, "config.v2.json", |config| {
                config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "unless-stopped"});
            });
            linux.machine().guard_starts(true).unwrap();
            let file = |name: &str| linux.layout().state.join(format!("containers.{name}"));
            let line = "dreamference-vllm-8000 2026-12-24T01:30:00Z\n";
            fs::write(file("stopped"), line).unwrap();
            assert_eq!(
                linux.started().0,
                ["dreamference-matrix", "dreamference-stt"]
            );
            let read = || {
                ["ask", "tries", "stopped", "undone", "json"].map(|name| fs::read(file(name)).ok())
            };
            let put = |files: [Option<Vec<u8>>; 5], names: &[&str]| {
                for (name, bytes) in ["ask", "tries", "stopped", "undone", "json"]
                    .iter()
                    .zip(files)
                {
                    if let Some(bytes) = bytes.filter(|_| names.contains(name)) {
                        fs::write(file(name), bytes).unwrap();
                    }
                }
            };
            let mut before = read();
            linux.leave().unwrap();
            if later {
                before = read();
                linux.boots();
                linux.started().1.unwrap();
            }
            put(before, left);

            linux.record(State::Adopting);
            if stops {
                // Behind the file of the policies, with the one of the undo still there.
                let undone = read();
                KILLED.set(Some(Kill::Before));
                let run = std::panic::AssertUnwindSafe(|| linux.machine().guard_starts(true));
                assert!(std::panic::catch_unwind(run).is_err());
                // Before the first change of a policy, and behind the file.
                assert!(linux.policy("b1").contains("on-failure"));
                assert!(!file("undone").exists());
                put(undone, &["undone"]);
            } else {
                linux.machine().guard_starts(true).unwrap();
                assert!(linux.started().1.is_ok());
            }
            linux.leave().unwrap();
            for _ in 0..2 {
                docker_boots(&linux);
                if linux.base().join("system").join(CONTAINERS).exists() {
                    linux.started().1.unwrap();
                }
            }
            let policy = |id: &str| linux.policy(id);
            let at = format!("{later} {left:?} {stops}");
            assert!(
                policy("b1").contains(":3,\"Name\":\"on-failure\""),
                "{at} {}",
                policy("b1")
            );
            assert!(policy("b2").contains("\"no\""), "{at}");
            assert!(policy("c1").contains("unless-stopped"), "{at}");
            let runs = ["b1", "b2", "c1"].map(|id| {
                let folder = linux.base().join("docker/containers").join(id);
                json(&folder, "config.v2.json")["State"]["Running"] == true
            });
            assert_eq!(runs, [true, false, true], "{at}");
        }
    }
}

/// The record can be there and the service not, as an earlier version wrote the record first.
#[test]
fn the_undo_makes_the_service_that_an_earlier_version_did_not_reach() {
    let linux = Linux::new();
    linux.record(State::Leaving);
    let made = linux.container("c1", "dreamference-stt", "no");
    change(&made, "config.v2.json", |config| {
        config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "unless-stopped"});
    });
    DOCKER_RUNS.set(false);
    linux.leave().unwrap();
    DOCKER_RUNS.set(true);
    assert!(linux.base().join("system").join(CONTAINERS).exists());
    assert_eq!(linux.started(), (vec!["dreamference-stt".into()], Ok(())));
    assert!(linux.policy("c1").contains("unless-stopped"));
}

/// A second undo in a later boot, before Docker has run in it: the boot of the first undo says nothing
/// about a container that was asked for since.
#[test]
fn a_second_undo_waits_for_a_boot_of_its_own() {
    let linux = Linux::new();
    linux.record(State::Adopting);
    linux.machine().guard_starts(true).unwrap();
    linux.leave().unwrap();
    linux.boots();
    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    linux.record(State::Adopting);
    linux.leave().unwrap();
    assert!(linux.base().join("system").join(CONTAINERS).exists());

    let made = linux.container("c1", "dreamference-stt", "no");
    change(&made, "config.v2.json", |config| {
        config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "unless-stopped"});
    });
    linux.boots();
    assert_eq!(linux.started(), (vec!["dreamference-stt".into()], Ok(())));
    assert!(linux.policy("c1").contains("unless-stopped"));
}

/// Step 1 and the last one: the service is there before the first record, and whatever stops the end of
/// the undo, the next boot finishes it.
#[test]
fn the_service_comes_before_the_record_and_goes_after_everything_else() {
    for point in 0.. {
        let linux = Linux::new();
        let exists = |unit: &str| linux.base().join("system").join(unit).exists();
        linux.container("b1", "dreamference-matrix", "unless-stopped");
        linux.machine().prepare_rescue(&linux.layout()).unwrap();
        for name in ["ask", "stopped", "json"] {
            let file = linux.layout().state.join(format!("containers.{name}"));
            assert!(file.exists(), "{name}");
        }
        assert!(exists(CONTAINERS) && exists(WATCH));
        linux.record(State::Adopting);
        linux.machine().guard_starts(true).unwrap();
        linux.leave().unwrap();
        linux.boots();
        CRASH.set(Some(point));
        let run = std::panic::AssertUnwindSafe(|| linux.started().1.unwrap());
        let finished = std::panic::catch_unwind(run).is_ok();
        CRASH.set(None);
        if exists(CONTAINERS) {
            linux.boots();
            linux.started().1.unwrap();
        }
        assert!(!exists(CONTAINERS) && !exists(WATCH), "point {point}");
        assert!(linux.policy("b1").contains("unless-stopped"));
        if finished {
            assert!(point > 1, "{point}");
            linux.leaves_nothing();
            break;
        }
    }
}

/// `on-failure:2` means two more attempts, as Docker counts them, until somebody starts it.
#[test]
fn a_container_that_keeps_failing_is_started_only_as_often_as_its_policy_says() {
    let linux = Linux::new();
    linux.record(State::Stable);
    let folder = linux.container("b1", "dreamference-matrix", "on-failure:2");
    let tried = linux.container("b2", "dreamference-stt", "on-failure:2");
    change(&tried, "config.v2.json", |config| {
        config["RestartCount"] = 1.into();
    });
    linux.machine().guard_starts(true).unwrap();
    let fails = |folder: &Path| {
        change(folder, "config.v2.json", |config| {
            config["State"]["ExitCode"] = 1.into();
        });
    };
    let mut rounds = Vec::new();
    for _ in 0..4 {
        rounds.push(linux.started().0.len());
        fails(&folder);
        fails(&tried);
    }
    // The second one had failed once before the set-up.
    assert_eq!(rounds, [2, 1, 0, 0]);
    docker(&["start", "b1"]).unwrap();
    fails(&folder);
    assert_eq!(
        linux.started(),
        (vec!["dreamference-matrix".into()], Ok(()))
    );
    // Without a number there is no end.
    linux.container("b1", "dreamference-matrix", "on-failure:0");
    linux.machine().guard_starts(true).unwrap();
    for _ in 0..4 {
        assert_eq!(linux.started().0, ["dreamference-matrix"]);
        fails(&folder);
    }
}

/// At boot and after a crash alike: what Docker would have started, and nothing that a person stopped.
#[test]
fn the_containers_start_by_the_record_but_none_that_a_person_stopped() {
    let linux = Linux::new();
    linux.record(State::Stable);
    linux.container("a1", "somebody-elses", "always");
    linux.container("b1", "dreamference-vllm-8000", "unless-stopped");
    let stopped = linux.container("b2", "dreamference-matrix", "unless-stopped");
    let killed = linux.container("b3", "dreamference-gate-8000", "always");
    let done = linux.container("b4", "ragon-forge", "on-failure");
    linux.machine().guard_starts(true).unwrap();
    // Made while the record exists, and one that no policy was ever meant for.
    let made = linux.container("c1", "dreamference-searxng", "no");
    change(&made, "config.v2.json", |config| {
        config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "unless-stopped"});
    });
    linux.container("c2", "dreamference-once", "no");
    let never = linux.container("c3", "dreamference-stt", "no");
    change(&never, "config.v2.json", |config| {
        config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "unless-stopped"});
        config["HasBeenStartedBefore"] = false.into();
    });
    // `docker stop`, a kill behind Docker's back, and an end without a fault.
    change(&stopped, "config.v2.json", |config| {
        config["HasBeenManuallyStopped"] = true.into();
    });
    let stops = linux.layout().state.join("containers.stopped");
    fs::write(
        &stops,
        "torn\ndreamference-gate-8000 2026-12-24T01:30:00Z\ndreamference-gate-8000 2026-12-23T01:30:00Z\n",
    )
    .unwrap();
    change(&done, "config.v2.json", |config| {
        config["State"]["ExitCode"] = 0.into();
    });
    let two = ["dreamference-searxng", "dreamference-vllm-8000"];
    for _ in 0..2 {
        assert_eq!(linux.started(), (two.map(String::from).into(), Ok(())));
    }
    // A person started it again after the kill.
    change(&killed, "config.v2.json", |config| {
        config["State"]["StartedAt"] = "2026-12-24T02:00:00.5Z".into();
    });
    let (started, said) = linux.started();
    assert_eq!(said, Ok(()));
    assert_eq!(started, ["dreamference-gate-8000", two[0], two[1]]);
    // One that does not start keeps no other down, and is named.
    change(&killed, "config.v2.json", |config| {
        config["Image"] = "gone".into();
    });
    let (started, said) = linux.started();
    assert_eq!(started, two);
    assert!(said.unwrap_err().starts_with("dreamference-gate-8000 "));

    for state in [State::Held, State::Checking, State::Repair] {
        linux.record(state);
        let (started, said) = linux.started();
        assert!(started.is_empty() && said.is_err(), "{started:?}");
    }
    linux.record(State::Stable);
    // An unreadable stop is not taken for none.
    fs::remove_file(&stops).unwrap();
    symlink("/etc/hostname", &stops).unwrap();
    let (started, said) = linux.started();
    assert!(started.is_empty() && said.is_err());
}

/// The boot job undoes a set-up before Docker runs. The containers' service then does the rest.
#[test]
fn an_undo_before_docker_runs_is_finished_with_docker() {
    let linux = Linux::new();
    linux.record(State::Leaving);
    linux.container("b1", "dreamference-vllm-8000", "unless-stopped");
    let stopped = linux.container("b2", "ragon-forge", "on-failure");
    let (before, files) = (["b1", "b2"].map(|id| linux.policy(id)), linux.files());
    linux.machine().guard_starts(true).unwrap();
    change(&stopped, "config.v2.json", |config| {
        config["HasBeenManuallyStopped"] = true.into();
    });
    DOCKER_RUNS.set(false);
    linux.leave().unwrap();
    assert!(linux.base().join("system").join(CONTAINERS).exists());
    let (started, said) = linux.started();
    assert!(started.is_empty() && said.is_err());

    DOCKER_RUNS.set(true);
    assert_eq!(
        linux.started(),
        (vec!["dreamference-vllm-8000".into()], Ok(()))
    );
    assert_eq!(["b1", "b2"].map(|id| linux.policy(id)), before);
    // The service goes after one more boot. Docker starts them now.
    assert_eq!(linux.started(), (vec![], Ok(())));
    linux.boots();
    assert_eq!(linux.started(), (vec![], Ok(())));
    assert_eq!(linux.files(), files);
    linux.leaves_nothing();
}

/// The boot job undoes a set-up that was cut off, and Docker was first: it has seen the policy `no`.
#[test]
fn an_undo_after_docker_has_started_starts_the_containers_itself() {
    let linux = Linux::new();
    linux.record(State::Leaving);
    linux.container("b1", "dreamference-vllm-8000", "unless-stopped");
    let stopped = linux.container("b2", "dreamference-matrix", "unless-stopped");
    linux.machine().guard_starts(true).unwrap();
    change(&stopped, "config.v2.json", |config| {
        config["HasBeenManuallyStopped"] = true.into();
    });
    linux.leave().unwrap();
    assert_eq!(STARTED.take(), ["dreamference-vllm-8000"]);
}

#[test]
fn a_boot_job_that_would_not_run_is_found() {
    fn off(_: &[&str]) -> Result<String> {
        Ok("disabled\n".into())
    }
    let linux = Linux::new();
    linux.record(State::Stable);
    linux.machine().guard_starts(true).unwrap();
    linux.machine().guards().unwrap();
    let file = linux.base().join("system").join(JOB);
    let text = fs::read_to_string(&file).unwrap();
    let rescue = linux.folders.rescue();
    let start = format!("ExecStart=\"{}\" --resume\n", rescue.display());
    assert!(
        text.contains(&start) && text.contains("Type=oneshot\n"),
        "{text}"
    );

    let switched_off = Machine {
        tool: off,
        ..linux.machine()
    };
    let why = switched_off.guards().unwrap_err();
    assert!(why.contains("is switched off"), "{why}");
    fs::write(&file, text.replace("--resume", "--status")).unwrap();
    let why = linux.machine().guards().unwrap_err();
    assert!(why.contains("was changed"), "{why}");
    fs::remove_file(&file).unwrap();
    let why = linux.machine().guards().unwrap_err();
    assert!(why.contains("cannot be read"), "{why}");
    linux.machine().guard_starts(true).unwrap();
    linux.machine().guards().unwrap();
    linux.machine().guard_starts(false).unwrap();
    assert!(!file.exists());
}

/// Tracker #3867: what is written down about the services and the containers is root's.
#[test]
fn notes_that_a_user_can_write_are_not_used() {
    fn services(path: &Path) -> Result<()> {
        refuse(path, "services")
    }
    fn undone(path: &Path) -> Result<()> {
        refuse(path, "containers.undone")
    }
    fn refuse(path: &Path, name: &str) -> Result<()> {
        if path.ends_with(name) {
            return Err(format!("a user can write {name}"));
        }
        Ok(())
    }
    let linux = before_the_last_run();
    let machine = |trusted| Machine {
        trusted,
        ..linux.machine()
    };
    STARTED.take();
    let why = machine(undone).start_containers().unwrap_err();
    assert!(why.contains("containers.undone"), "{why}");
    assert_eq!(STARTED.take(), Vec::<String>::new());
    fs::create_dir_all(linux.layout().state.join("services")).unwrap();
    for on in [true, false] {
        let why = machine(services).guard_starts(on).unwrap_err();
        assert!(why.contains("services"), "{why}");
    }
}

/// Owner, rights and content.
fn looks(path: &Path) -> (u32, u32, u32, String) {
    use std::os::unix::fs::MetadataExt;
    let data = fs::metadata(path).unwrap();
    let text = fs::read_to_string(path).unwrap();
    (data.uid(), data.gid(), data.mode(), text)
}

/// Tracker #3867: a lock or a note that is another file as well is given to no service, and nothing is
/// changed before that is known. Everything here passes as root's.
#[test]
fn a_file_with_another_name_is_given_to_no_service() {
    for name in [
        "services/user.ragon-web.service.lock",
        "containers.ask",
        "containers.stopped",
    ] {
        let linux = Linux::new();
        linux.machine().prepare_rescue(&linux.layout()).unwrap();
        linux.record(State::Adopting);
        let other = linux.base().join("of somebody else");
        fs::write(&other, "stays").unwrap();
        let path = linux.layout().state.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let _ = fs::remove_file(&path);
        fs::hard_link(&other, &path).unwrap();
        let (before, files) = (looks(&other), linux.files());
        let why = linux.machine().guard_starts(true).unwrap_err();
        assert!(why.contains(name.rsplit('/').next().unwrap()), "{why}");
        assert_eq!(looks(&other), before, "{name}");
        assert_eq!(linux.files(), files, "{name}: a start was changed");
        fs::remove_file(&other).unwrap();
        linux.machine().guard_starts(true).unwrap();
    }
}

impl Linux {
    fn generation(&self, id: &str) -> Generation {
        fs::create_dir_all(self.layout().state.join("saved").join(id)).unwrap();
        Generation {
            id: id.into(),
            version: id.into(),
            manifest: String::new(),
        }
    }

    /// An operation starts this version while the record names the one that is left.
    fn goes_to(&self, to: &Generation, left: &str) {
        let layout = self.layout();
        let record = fs::read(layout.record()).unwrap();
        let mut leaves: serde_json::Value = serde_json::from_slice(&record).unwrap();
        leaves["installed"]["id"] = left.into();
        fs::write(layout.record(), leaves.to_string()).unwrap();
        self.machine().hand_over(&layout, to).unwrap();
        fs::write(layout.record(), record).unwrap();
    }

    fn names(&self) -> Vec<String> {
        let folder = self.base().join("docker/containers");
        let mut names: Vec<_> = fs::read_dir(folder)
            .unwrap()
            .map(|item| item.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

/// A model server with everything that its arguments can say.
fn server(linux: &Linux, id: &str) -> PathBuf {
    let hub = linux.base().join("hub");
    for (name, revision) in [("a--main", "r1"), ("a--drafter", "r7"), ("b--named", "r3")] {
        let model = hub.join(format!("models--{name}"));
        fs::create_dir_all(model.join("snapshots").join(revision)).unwrap();
        fs::write(model.join("snapshots").join(revision).join("weights"), "w").unwrap();
        fs::create_dir_all(model.join("refs")).unwrap();
        fs::write(model.join("refs/main"), format!("{revision}\n")).unwrap();
    }
    let folder = linux.container(id, "dreamference-vllm-8000", "unless-stopped");
    change(&folder, "config.v2.json", |config| {
        config["Image"] = "sha256:one".into();
        config["Config"] = serde_json::json!({
            "Image": "registry/engine@sha256:9", "Hostname": id, "Env": ["A=1", "HF_HUB_OFFLINE=0"],
            "Cmd": ["serve", "--model", "/root/.cache/huggingface/hub/models--a--main/snapshots/r1", "--served-model-name", "a/main",
                "--draft={\"path\":\"/root/.cache/huggingface/hub/models--a--drafter/snapshots/r7\"}", "b/named"],
            "Labels": {"x": "y"}
        });
        config["NetworkSettings"] = serde_json::json!({"Networks": {
            "bridge": {"NetworkID": "n0"},
            "side": {"NetworkID": "n1", "IPAMConfig": {"IPv4Address": "10.1.1.2"}, "Aliases": ["web", id],
                "IPAddress": "10.1.1.2"}
        }});
    });
    change(&folder, "hostconfig.json", |host| {
        host["NetworkMode"] = "side".into();
        host["Binds"] = serde_json::json!([
            format!("{}:/root/.cache/huggingface/hub:ro", hub.display()),
            "named-volume:/data"
        ]);
        host["Memory"] = 77.into();
    });
    folder
}

/// The version that was left comes back: a container that the other version replaced is made again as it
/// was, and what only the other version knows stays down.
#[test]
fn a_version_that_comes_back_gets_its_own_containers() {
    let linux = Linux::new();
    linux.record(State::Stable);
    server(&linux, "b1");
    linux.container("b2", "dreamference-matrix", "unless-stopped");
    linux.container("b3", "dreamference-stt", "unless-stopped");
    linux.container("b4", "dreamference-once", "no");
    for name in ["b2", "b3"] {
        change(
            &linux.base().join("docker/containers").join(name),
            "config.v2.json",
            |config| {
                config["Image"] = "sha256:side".into();
            },
        );
    }
    let layout = linux.layout();
    let (old, new) = (linux.generation("old"), linux.generation("new"));
    let mut machine = linux.machine();
    machine.guard_starts(true).unwrap();
    let policy = |name: &'static str| {
        let folder = linux.base().join("docker/containers/b1");
        change(&folder, "hostconfig.json", |host| {
            host["RestartPolicy"] = serde_json::json!({"Name": name, "MaximumRetryCount": 0});
        });
    };
    // Whatever somebody did since the set-up: one that is made again has none.
    policy("unless-stopped");
    machine.keep_containers(&layout, &old).unwrap();
    policy("no");

    let launch = machine.kept_launch(&layout, &old).unwrap().unwrap();
    assert_eq!(machine.kept_launch(&layout, &new).unwrap(), None);
    assert_eq!(launch.images["dreamference-vllm-8000"], "sha256:one");
    assert_eq!(launch.images.len(), 3);
    let models: Vec<_> = launch
        .models
        .iter()
        .map(|model| (model.name.as_str(), model.revision.as_str()))
        .collect();
    assert_eq!(
        models,
        [("a/main", "r1"), ("a/drafter", "r7"), ("b/named", "r3")]
    );
    assert!(
        launch
            .models
            .iter()
            .all(|model| model.snapshot.join("weights").is_file())
    );
    let kept = layout.state.join("saved/old/containers.json");
    assert_eq!(
        fs::metadata(&kept).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // The other version makes its own server, stops one of the old ones and brings one more.
    let folder = linux.base().join("docker/containers");
    fs::remove_dir_all(folder.join("b1")).unwrap();
    let other = linux.container("d1", "dreamference-vllm-8000", "no");
    change(&other, "config.v2.json", |config| {
        config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "always"});
        config["State"]["Running"] = true.into();
    });
    fs::remove_dir_all(folder.join("b3")).unwrap();
    let stopped = linux.container("d3", "dreamference-stt", "no");
    change(&stopped, "config.v2.json", |config| {
        config["HasBeenManuallyStopped"] = true.into();
        config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "always"});
    });
    let more = linux.container("d5", "dreamference-more", "no");
    change(&more, "config.v2.json", |config| {
        config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "always"});
    });

    // Then it is left as well. The rollback stops the container that both share, as a person would.
    for id in ["d1", "d3", "d5"] {
        change(&folder.join(id), "config.v2.json", |config| {
            config["Image"] = "sha256:two".into()
        });
    }
    machine.keep_containers(&layout, &new).unwrap();
    docker(&["stop", "b2"]).unwrap();

    // Nothing is made while the record refuses, and Docker may not even run.
    DOCKER_RUNS.set(false);
    for _ in 0..2 {
        linux.goes_to(&old, "new");
    }
    DOCKER_RUNS.set(true);
    linux.record(State::Checking);
    let before = linux.names();
    assert!(linux.started().1.is_err());
    assert_eq!(linux.names(), before);
    linux.record(State::Stable);
    machine.open();
    assert_eq!(
        fs::read_to_string(layout.state.join("containers.ask")).unwrap(),
        "a version is back\n"
    );

    let up = ["dreamference-matrix", "dreamference-vllm-8000"];
    assert_eq!(linux.started(), (up.map(String::from).to_vec(), Ok(())));
    let all = [
        "b2",
        "b4",
        "d5",
        "new-dreamference-stt",
        "new-dreamference-vllm-8000",
    ];
    assert_eq!(linux.names(), all);
    let made = json(&folder.join(all[4]), "config.v2.json");
    let config = &made["Config"];
    assert_eq!(
        (&config["Image"], &config["Hostname"]),
        (&"sha256:one".into(), &"".into())
    );
    assert_eq!(
        config["Env"],
        serde_json::json!(["A=1", "HF_HUB_OFFLINE=1"])
    );
    assert_eq!(
        config["Labels"],
        serde_json::json!({"x": "y", "ragon.restart": "unless-stopped", "ragon.generation": "old"})
    );
    assert_eq!(
        config["Cmd"][2],
        "/root/.cache/huggingface/hub/models--a--main/snapshots/r1"
    );
    let side = serde_json::json!({"side": {"IPAMConfig": {"IPv4Address": "10.1.1.2"}, "Aliases": ["web"],
        "Links": null, "DriverOpts": null}});
    assert_eq!(made["NetworkSettings"]["Networks"], side);
    let host = json(&folder.join(all[4]), "hostconfig.json");
    assert_eq!(
        (&host["Memory"], &host["RestartPolicy"]["Name"]),
        (&77.into(), &"no".into())
    );

    // Once in place they are containers as any other: a stop is kept, and nothing is made again.
    change(&folder.join(all[4]), "config.v2.json", |config| {
        config["HasBeenManuallyStopped"] = true.into();
    });
    assert!(!layout.state.join("containers.wanted").exists());
    assert_eq!(linux.started(), (vec![up[0].into()], Ok(())));
    fs::remove_dir_all(folder.join(all[4])).unwrap();
    assert_eq!(linux.started(), (vec![up[0].into()], Ok(())));

    // The images are given up when no version needs them any more.
    machine.forget_containers(&layout, Some(&old));
    assert_eq!(TAGS.with_borrow(BTreeSet::len), 3);
    machine.forget_containers(&layout, None);
    assert_eq!(TAGS.with_borrow(BTreeSet::len), 0);
}

/// An update stops the containers, and then they run again under the new version, or under the old one
/// when it fails. What a person stopped before stays down.
#[test]
fn an_update_or_a_return_starts_the_containers_that_it_stopped() {
    let linux = Linux::new();
    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    linux.record(State::Stable);
    let ours = |id: &str, name: &str| {
        let folder = linux.container(id, name, "no");
        change(&folder, "config.v2.json", |config| {
            config["Image"] = "sha256:one".into();
            config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "on-failure:2"});
            config["State"]["Running"] = true.into();
            config["State"]["ExitCode"] = 0.into();
        });
    };
    let (old, new, next) = (
        linux.generation("old"),
        linux.generation("new"),
        linux.generation("next"),
    );
    let layout = linux.layout();
    let mut machine = linux.machine();
    ours("b1", "dreamference-matrix");
    ours("b2", "dreamference-stt");
    docker(&["stop", "b2"]).unwrap();
    machine.keep_containers(&layout, &old).unwrap();
    ours("b3", "dreamference-more");
    machine.keep_containers(&layout, &new).unwrap();
    let both = ["dreamference-matrix", "dreamference-more"].map(String::from);
    let stop = || {
        for id in ["b1", "b3"] {
            docker(&["stop", id]).unwrap();
        }
    };

    // The rollback fails. The old version does not know one of them.
    docker(&["stop", "b1"]).unwrap();
    linux.goes_to(&old, "new");
    stop();
    linux.goes_to(&new, "new");
    assert_eq!(linux.started(), (both.to_vec(), Ok(())));
    // Docker starts anew, and they had crashed with it.
    for id in ["b1", "b3"] {
        let folder = linux.base().join("docker/containers").join(id);
        change(&folder, "config.v2.json", |config| {
            config["State"]["ExitCode"] = 255.into();
        });
    }
    assert_eq!(linux.started(), (both.to_vec(), Ok(())));

    // An update to a version that has no containers of its own yet.
    machine.keep_containers(&layout, &new).unwrap();
    stop();
    linux.goes_to(&next, "new");
    assert_eq!(linux.started(), (both.to_vec(), Ok(())));
}

/// What is missing is named. It is not looked for elsewhere, the container that is there is not removed,
/// and the others start.
#[test]
fn a_container_that_cannot_be_put_back_says_why_and_keeps_no_other_down() {
    let linux = Linux::new();
    linux.record(State::Stable);
    server(&linux, "b1");
    linux.container("b2", "dreamference-matrix", "unless-stopped");
    let layout = linux.layout();
    let folder = linux.base().join("docker/containers");
    change(&folder.join("b2"), "config.v2.json", |config| {
        config["Image"] = "sha256:side".into()
    });
    let old = linux.generation("old");
    let mut machine = linux.machine();
    machine.guard_starts(true).unwrap();
    machine.keep_containers(&layout, &old).unwrap();
    fs::remove_dir_all(folder.join("b1")).unwrap();
    let other = linux.container("d1", "dreamference-vllm-8000", "no");
    change(&other, "config.v2.json", |config| {
        config["Image"] = "sha256:two".into();
        config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "always"});
    });
    linux.goes_to(&old, "0.9.13");

    let hub = linux.base().join("hub");
    let wanted = layout.state.join("containers.wanted");
    let gone = |path: &Path, name: &str| {
        let aside = linux.base().join("aside");
        fs::rename(path, &aside).unwrap();
        let (started, said) = linux.started();
        assert_eq!(started, ["dreamference-matrix"]);
        let said = said.unwrap_err();
        assert!(
            said.contains("dreamference-vllm-8000 was not put back") && said.contains(name),
            "{said}"
        );
        assert_eq!(linux.names(), ["b2", "d1"]);
        fs::rename(&aside, path).unwrap();
    };
    gone(
        &hub.join("models--a--drafter/snapshots/r7/weights"),
        "a/drafter",
    );
    gone(&hub, "hub");
    fs::write(hub.join("models--b--named/refs/main"), "r4").unwrap();
    let (started, said) = linux.started();
    assert_eq!(started, ["dreamference-matrix"]);
    assert!(
        said.unwrap_err()
            .contains("b/named is not at the revision r3")
    );
    fs::write(hub.join("models--b--named/refs/main"), "r3").unwrap();
    let text = fs::read_to_string(&wanted).unwrap();
    // The stand-in for Docker does not have this one.
    fs::write(&wanted, text.replace("sha256:one", "gone")).unwrap();
    assert!(linux.started().1.is_err());
    assert_eq!(linux.names(), ["b2", "d1"]);

    // Left again before all is in place: what is still missing belongs to this version all the same, and
    // its images are held.
    let next = linux.generation("next");
    machine.keep_containers(&layout, &next).unwrap();
    let launch = machine.kept_launch(&layout, &next).unwrap().unwrap();
    assert_eq!(launch.images["dreamference-vllm-8000"], "gone");
    machine.forget_containers(&layout, None);
    let tags = TAGS.with_borrow(|tags| tags.iter().cloned().collect::<Vec<_>>());
    assert_eq!(
        tags,
        [
            "ragon-kept/dreamference-matrix:old",
            "ragon-kept/dreamference-vllm-8000:old"
        ]
    );

    // A person makes the container anew, which settles it.
    fs::remove_dir_all(&other).unwrap();
    let own = linux.container("e1", "dreamference-vllm-8000", "no");
    change(&own, "config.v2.json", |config| {
        config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "always"});
    });
    let both = ["dreamference-matrix", "dreamference-vllm-8000"];
    let (started, said) = linux.started();
    assert_eq!(started, both);
    assert!(said.unwrap_err().contains("left as it is"));
    assert_eq!(linux.started(), (both.map(String::from).to_vec(), Ok(())));
    assert_eq!(linux.names(), ["b2", "e1"]);
    assert!(!wanted.exists());
}

/// Only a Docker that answers can say that an image is missing.
#[test]
fn an_image_is_missing_only_if_docker_says_so() {
    let linux = Linux::new();
    let machine = linux.machine();
    assert!(machine.image_present("sha256:one"));
    assert!(!machine.image_present("gone"));
    DOCKER_RUNS.set(false);
    assert!(machine.image_present("gone"));
}

/// The undo of the set-up gives up what was held for a version that would come back.
#[test]
fn the_undo_keeps_nothing_for_another_version() {
    let linux = Linux::new();
    linux.record(State::Stable);
    server(&linux, "b1");
    let (layout, old) = (linux.layout(), linux.generation("old"));
    let mut machine = linux.machine();
    machine.guard_starts(true).unwrap();
    machine.keep_containers(&layout, &old).unwrap();
    linux.goes_to(&old, "0.9.13");
    assert!(layout.state.join("containers.wanted").exists());
    linux.leave().unwrap();
    assert!(!layout.state.join("containers.wanted").exists());
    assert_eq!(TAGS.with_borrow(BTreeSet::len), 0);
}

/// The server `b1` was kept for the version `old`, another one has its name now, and `old` is back.
fn replaced_server(linux: &Linux, change_first: impl FnOnce(&Path)) -> PathBuf {
    linux.record(State::Stable);
    change_first(&server(linux, "b1"));
    let old = linux.generation("old");
    let mut machine = linux.machine();
    machine.guard_starts(true).unwrap();
    machine.keep_containers(&linux.layout(), &old).unwrap();
    let folder = linux.base().join("docker/containers");
    fs::remove_dir_all(folder.join("b1")).unwrap();
    let other = linux.container("d1", "dreamference-vllm-8000", "no");
    change(&other, "config.v2.json", |config| {
        config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "always"});
    });
    linux.goes_to(&old, "0.9.13");
    folder
}

/// #2020: what a person has made under the name stays, also if it was never started.
#[test]
fn a_container_that_a_person_made_and_never_started_is_left_alone() {
    let linux = Linux::new();
    let folder = replaced_server(&linux, |_| {});
    MAKES_NONE.set(true);
    linux.started().1.unwrap_err();
    let own = linux.container("e1", "dreamference-vllm-8000", "no");
    change(&own, "config.v2.json", |config| {
        config["HasBeenStartedBefore"] = false.into();
        config["State"]["StartedAt"] = "0001-01-01T00:00:00Z".into();
    });
    let (started, said) = linux.started();
    assert_eq!((started, linux.names()), (vec![], vec!["e1".to_string()]));
    let why = said.unwrap_err();
    assert!(
        why.contains("dreamference-vllm-8000") && why.contains("left as it is"),
        "{why}"
    );
    // It was said once, and the name belongs to the person now.
    assert!(!linux.layout().state.join("containers.wanted").exists());
    assert_eq!(linux.started(), (vec![], Ok(())));
    assert!(folder.join("e1").exists());
}

/// #2021: a volume without a name of its own comes back by the one that Docker gave it.
#[test]
fn a_container_that_is_made_again_has_its_anonymous_volumes() {
    let linux = Linux::new();
    let folder = replaced_server(&linux, |server| {
        change(server, "config.v2.json", |config| {
            config["Config"]["Volumes"] = serde_json::json!({"/state": {}});
            config["MountPoints"] = serde_json::json!({
                "/state": {"Type": "volume", "Name": "v77", "Destination": "/state", "RW": true}});
        });
    });
    assert_eq!(linux.started().1, Ok(()));
    let made = json(&folder.join("new-dreamference-vllm-8000"), "config.v2.json");
    assert_eq!(made["MountPoints"]["/state"]["Name"], "v77");
}

/// #2022: the memory guard stops a container after it was written down as running.
#[test]
fn a_stop_by_the_memory_guard_wins_over_what_was_written_down() {
    let linux = Linux::new();
    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    linux.record(State::Stable);
    let ours = linux.container("b1", "dreamference-matrix", "no");
    change(&ours, "config.v2.json", |config| {
        config["Image"] = "sha256:one".into();
        config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "always"});
        config["State"]["Running"] = true.into();
    });
    let new = linux.generation("new");
    let mut machine = linux.machine();
    machine
        .keep_containers(&linux.layout(), &linux.generation("0.9.13"))
        .unwrap();
    linux.goes_to(&new, "0.9.13");
    let stops = linux.layout().state.join("containers.stopped");
    fs::write(stops, "dreamference-matrix 2026-12-24T08:00:00Z\n").unwrap();
    assert_eq!(linux.started(), (vec![], Ok(())));
}

/// #2023: an update writes the list only when no other run is at work on the containers.
#[test]
fn an_update_waits_for_a_run_that_puts_containers_back() {
    let linux = Linux::new();
    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    linux.record(State::Stable);
    server(&linux, "b1");
    let (layout, old) = (linux.layout(), linux.generation("0.9.13"));
    linux.machine().keep_containers(&layout, &old).unwrap();
    let lock = fs::File::open(layout.state.join("containers.lock")).unwrap();
    lock.lock().unwrap();
    let machine = || Machine {
        lock_patience: std::time::Duration::from_millis(100),
        ..linux.machine()
    };
    let why = machine().keep_containers(&layout, &old).unwrap_err();
    assert!(why.contains("at work on the containers"), "{why}");
    let why = machine().hand_over(&layout, &old).unwrap_err();
    assert!(why.contains("at work on the containers"), "{why}");
    assert!(!layout.state.join("containers.wanted").exists());
}

/// #2024: a start of what was written down counts for the policy as any other.
#[test]
fn a_pending_start_counts_for_the_policy() {
    let linux = Linux::new();
    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    linux.record(State::Stable);
    let ours = linux.container("b1", "dreamference-matrix", "no");
    change(&ours, "config.v2.json", |config| {
        config["Image"] = "sha256:one".into();
        config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "on-failure:2"});
        config["RestartCount"] = 1.into();
    });
    let new = linux.generation("new");
    linux
        .machine()
        .keep_containers(&linux.layout(), &linux.generation("0.9.13"))
        .unwrap();
    linux.goes_to(&new, "0.9.13");
    let fails = || {
        change(&ours, "config.v2.json", |config| {
            config["State"]["Running"] = false.into();
            config["State"]["ExitCode"] = 1.into();
        });
    };
    let up = vec!["dreamference-matrix".to_string()];
    assert_eq!(linux.started(), (up, Ok(())));
    fails();
    assert_eq!(linux.started(), (vec![], Ok(())));
}

/// #2025: a run is stopped when the other container is gone and its own not made yet. The undo makes it.
#[test]
fn the_undo_makes_a_container_whose_return_was_interrupted() {
    let linux = Linux::new();
    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    replaced_server(&linux, |_| {});
    MAKES_NONE.set(true);
    linux.started().1.unwrap_err();
    assert_eq!(linux.names(), Vec::<String>::new());
    linux.leave().unwrap();
    let made = "new-dreamference-vllm-8000";
    assert_eq!(linux.names(), [made]);
    assert!(linux.policy(made).contains("unless-stopped"));
    linux.boots();
    assert_eq!(linux.started().1, Ok(()));
    linux.leaves_nothing();
}

/// The service finishes one return between the two notes of the next change: nothing is made twice, and what
/// the update stops comes back.
#[test]
fn a_run_between_the_two_notes_of_an_update_loses_nothing() {
    let linux = Linux::new();
    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    let folder = replaced_server(&linux, |server| {
        change(server, "config.v2.json", |config| {
            config["State"]["Running"] = true.into();
        });
    });
    // `old` is left again before anything was put back.
    linux
        .machine()
        .keep_containers(&linux.layout(), &linux.generation("old"))
        .unwrap();
    let up = vec!["dreamference-vllm-8000".to_string()];
    assert_eq!(linux.started(), (up.clone(), Ok(())));
    let made = "new-dreamference-vllm-8000";
    fs::write(folder.join(made).join("mark"), "").unwrap();
    docker(&["stop", made]).unwrap();
    linux.goes_to(&linux.generation("next"), "old");
    let (started, said) = linux.started();
    assert_eq!((linux.names(), said), (vec![made.to_string()], Ok(())));
    assert_eq!(started, up);
    assert!(folder.join(made).join("mark").exists(), "it was made twice");

    // `next` has the list from `old`. What is made for it is known to be its own at the next change.
    linux
        .machine()
        .keep_containers(&linux.layout(), &linux.generation("next"))
        .unwrap();
    let saved = linux.layout().state.join("saved/next");
    // The stand-in gives the next container the same ID, which Docker never does.
    change(&saved, "containers.json", |list| {
        list["containers"][&up[0]]["id"] = "earlier".into();
    });
    let list = json(&saved, "containers.json");
    fs::remove_dir_all(folder.join(made)).unwrap();
    linux.goes_to(&linux.generation("last"), "next");
    assert_eq!(linux.started(), (up.clone(), Ok(())));
    let labels = json(&folder.join(made), "config.v2.json")["Config"]["Labels"].clone();
    assert_eq!(
        (&labels["ragon.generation"], &list["generation"]),
        (&"last".into(), &"next".into())
    );
}

/// A person stops a container after the version is back and before the service has looked.
#[test]
fn a_stop_by_a_person_wins_over_what_was_written_down() {
    let linux = Linux::new();
    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    linux.record(State::Stable);
    let ours = linux.container("b1", "dreamference-matrix", "no");
    change(&ours, "config.v2.json", |config| {
        config["Image"] = "sha256:one".into();
        config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "always"});
        config["State"]["Running"] = true.into();
    });
    linux
        .machine()
        .keep_containers(&linux.layout(), &linux.generation("0.9.13"))
        .unwrap();
    linux.goes_to(&linux.generation("new"), "0.9.13");
    docker(&["stop", "b1"]).unwrap();
    assert_eq!(linux.started(), (vec![], Ok(())));
}

/// What cannot be made again does not keep the undo from its end while the container that has its place is there.
#[test]
fn the_undo_gives_a_container_up_in_the_next_boot() {
    let linux = Linux::new();
    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    replaced_server(&linux, |server| {
        change(server, "config.v2.json", |config| {
            config["MountPoints"] = serde_json::json!({
                "/state": {"Type": "volume", "Name": "gone", "Destination": "/state", "RW": true}});
        });
    });
    for _ in 0..2 {
        let why = linux.started().1.unwrap_err();
        assert!(why.contains("its volume gone cannot be used"), "{why}");
    }
    linux.leave().unwrap_err();
    assert!(linux.layout().state.join("containers.wanted").exists());
    assert_eq!(linux.names(), ["d1"]);
    linux.boots();
    // A Docker that does not answer is no reason.
    DOCKER_RUNS.set(false);
    linux.started().1.unwrap_err();
    DOCKER_RUNS.set(true);
    assert!(linux.layout().state.join("containers.wanted").exists());
    let why = linux.started().1.unwrap_err();
    assert!(why.contains("This was the last try"), "{why}");
    assert!(linux.policy("d1").contains("always"));
    linux.leaves_nothing();
}

/// The run that puts `b1` back is killed at this command, and afterwards the image of `b1` is gone. In its place is
/// `d1`, which ran.
fn cut_off(linux: &Linux, command: &'static str, before: impl FnOnce()) -> PathBuf {
    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    let other = replaced_server(linux, |_| {}).join("d1");
    change(&other, "config.v2.json", |config| {
        config["State"]["Running"] = true.into();
    });
    before();
    KILLED_AT.set(Some(command));
    let run = std::panic::AssertUnwindSafe(|| linux.started());
    assert!(std::panic::catch_unwind(run).is_err());
    assert_eq!(linux.names(), ["d1"]);
    loses_its_image(linux);
    other
}

fn loses_its_image(linux: &Linux) {
    change(&linux.layout().state, "containers.wanted", |list| {
        list["containers"]["dreamference-vllm-8000"]["create"]["Image"] = "gone".into();
    });
}

fn runs(folder: &Path) -> bool {
    json(folder, "config.v2.json")["State"]["Running"] == true
}

/// #4212: a run has stopped the container that is there and is killed before it is removed. The one that was to
/// come cannot be made any more, so the last run lets that one stay, as it was: it runs.
#[test]
fn the_undo_starts_again_what_a_cut_off_run_stopped() {
    let linux = Linux::new();
    let other = cut_off(&linux, "rm", || {});
    assert!(!runs(&other));
    linux.leave().unwrap_err();
    linux.boots();
    let (started, said) = linux.started();
    let why = said.unwrap_err();
    assert!(why.contains("This was the last try"), "{why}");
    assert_eq!(started, ["dreamference-vllm-8000"]);
    assert!(runs(&other) && linux.policy("d1").contains("always"));
    linux.leaves_nothing();
}

/// #4212: the same after one more change of the version, whose own list knows nothing of the stop.
#[test]
fn the_next_version_starts_again_what_a_cut_off_run_stopped() {
    let linux = Linux::new();
    let other = cut_off(&linux, "rm", || {});
    let (layout, old, third) = (
        linux.layout(),
        linux.generation("old"),
        linux.generation("third"),
    );
    let saved = |id: &str| layout.state.join("saved").join(id).join("containers.json");
    fs::copy(saved("old"), saved("third")).unwrap();
    // The image is there for this change, and gone again after it.
    change(&layout.state, "containers.wanted", |list| {
        list["containers"]["dreamference-vllm-8000"]["create"]["Image"] = "sha256:one".into();
    });
    linux.machine().keep_containers(&layout, &old).unwrap();
    linux.goes_to(&third, "old");
    loses_its_image(&linux);
    linux.leave().unwrap_err();
    linux.boots();
    let (started, said) = linux.started();
    said.unwrap_err();
    assert_eq!(started, ["dreamference-vllm-8000"]);
    assert!(runs(&other));
    linux.leaves_nothing();
}

/// #4212: it does not start. So the entry stays, and with it the service that tries it again.
#[test]
fn the_undo_keeps_its_list_until_what_it_stopped_runs_again() {
    let linux = Linux::new();
    let other = cut_off(&linux, "rm", || {});
    let image = |image: &str| {
        change(&other, "config.v2.json", |config| {
            config["Image"] = image.into();
        });
    };
    image("gone");
    linux.leave().unwrap_err();
    for _ in 0..2 {
        linux.boots();
        let why = linux.started().1.unwrap_err();
        assert!(
            why.contains("dreamference-vllm-8000 was not started") && why.contains("tried again"),
            "{why}"
        );
        assert!(linux.layout().state.join("containers.wanted").exists());
    }
    image("sha256:two");
    let (started, said) = linux.started();
    let why = said.unwrap_err();
    assert!(why.contains("This was the last try"), "{why}");
    assert_eq!(started, ["dreamference-vllm-8000"]);
    assert!(runs(&other) && linux.policy("d1").contains("always"));
    linux.leaves_nothing();
}

/// #4212: what a person has stopped stays down, whenever that was: before the run that was cut off, after a start
/// of their own, or when that run had not stopped it yet.
#[test]
fn the_undo_starts_nothing_again_that_a_person_stopped() {
    let person = |command: &str| docker(&[command, "d1"]).unwrap();
    for case in ["before", "after", "not yet"] {
        let linux = Linux::new();
        let other = match case {
            "before" => cut_off(&linux, "rm", || {
                person("stop");
            }),
            "after" => {
                let other = cut_off(&linux, "rm", || {});
                person("start");
                person("stop");
                other
            }
            _ => cut_off(&linux, "stop", || {}),
        };
        linux.leave().unwrap_err();
        if case == "not yet" {
            assert!(runs(&other));
            person("stop");
        }
        linux.boots();
        let (started, said) = linux.started();
        said.unwrap_err();
        assert_eq!(started, Vec::<String>::new(), "{case}");
        assert!(!runs(&other), "{case}");
        linux.leaves_nothing();
    }
}

/// #2025: what was removed and cannot be made in the next boot either is not forgotten: its entry is all that is
/// known of it.
#[test]
fn the_undo_keeps_a_missing_container_on_the_list_until_it_is_made() {
    let linux = Linux::new();
    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    replaced_server(&linux, |_| {});
    let wanted = linux.layout().state.join("containers.wanted");
    MAKES_NONE.set(true);
    linux.started().1.unwrap_err();
    MAKES_NONE.set(true);
    linux.leave().unwrap_err();
    for _ in 0..2 {
        linux.boots();
        MAKES_NONE.set(true);
        let why = linux.started().1.unwrap_err();
        assert!(
            why.contains("tried again") && !why.contains("last try"),
            "{why}"
        );
        assert!(wanted.exists() && linux.names().is_empty());
    }
    assert_eq!(linux.started().1, Ok(()));
    let made = "new-dreamference-vllm-8000";
    assert_eq!(linux.names(), [made]);
    assert!(linux.policy(made).contains("unless-stopped"));
    linux.leaves_nothing();
}

/// #2025: the same for one that is there and does not start.
#[test]
fn the_undo_keeps_a_container_on_the_list_until_it_has_started() {
    let linux = Linux::new();
    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    linux.record(State::Stable);
    let ours = linux.container("b1", "dreamference-matrix", "no");
    let image = |image: &str| {
        change(&ours, "config.v2.json", |config| {
            config["Image"] = image.into();
        });
    };
    change(&ours, "config.v2.json", |config| {
        config["Image"] = "sha256:one".into();
        config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "unless-stopped"});
        config["State"]["Running"] = true.into();
    });
    linux
        .machine()
        .keep_containers(&linux.layout(), &linux.generation("0.9.13"))
        .unwrap();
    docker(&["stop", "b1"]).unwrap();
    linux.goes_to(&linux.generation("new"), "0.9.13");
    image("gone");
    linux.leave().unwrap_err();
    linux.boots();
    linux.started().1.unwrap_err();
    image("sha256:one");
    assert_eq!(
        linux.started(),
        (vec!["dreamference-matrix".to_string()], Ok(()))
    );
    assert!(linux.policy("b1").contains("unless-stopped"));
    linux.leaves_nothing();
}

/// `dreamference-matrix` ran when it was written down, and the version is back.
fn waits_for_its_start(linux: &Linux) -> PathBuf {
    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    linux.record(State::Stable);
    let ours = linux.container("b1", "dreamference-matrix", "no");
    change(&ours, "config.v2.json", |config| {
        config["Image"] = "sha256:one".into();
        config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "always"});
        config["State"]["Running"] = true.into();
    });
    linux
        .machine()
        .keep_containers(&linux.layout(), &linux.generation("0.9.13"))
        .unwrap();
    docker(&["stop", "b1"]).unwrap();
    linux.goes_to(&linux.generation("new"), "0.9.13");
    linux.layout().state.join("containers.wanted")
}

/// While an operation is at work, nothing on the list is touched.
#[test]
fn the_list_waits_while_the_record_lets_nothing_start() {
    let linux = Linux::new();
    let wanted = waits_for_its_start(&linux);
    let before = fs::read(&wanted).unwrap();
    linux.record(State::Held);
    let (started, said) = linux.started();
    assert!(started.is_empty() && said.is_err());
    assert_eq!(fs::read(&wanted).unwrap(), before);
    linux.record(State::Stable);
    assert_eq!(
        linux.started(),
        (vec!["dreamference-matrix".to_string()], Ok(()))
    );
    assert!(!wanted.exists());
}

/// A run is stopped after a start and before the list says so. The next one neither starts a container again that a
/// person has stopped since, nor makes one twice.
#[test]
fn an_entry_that_was_already_served_changes_nothing() {
    let linux = Linux::new();
    let wanted = waits_for_its_start(&linux);
    let before = fs::read(&wanted).unwrap();
    assert_eq!(linux.started().1, Ok(()));
    docker(&["stop", "b1"]).unwrap();
    fs::write(&wanted, before).unwrap();
    assert_eq!(linux.started(), (vec![], Ok(())));
    assert!(!wanted.exists());

    let linux = Linux::new();
    let folder = replaced_server(&linux, |_| {});
    let wanted = linux.layout().state.join("containers.wanted");
    let before = fs::read(&wanted).unwrap();
    assert_eq!(linux.started().1, Ok(()));
    let made = "new-dreamference-vllm-8000";
    fs::write(folder.join(made).join("mark"), "").unwrap();
    docker(&["stop", made]).unwrap();
    fs::write(&wanted, before).unwrap();
    assert_eq!(linux.started(), (vec![], Ok(())));
    assert!(folder.join(made).join("mark").exists() && !wanted.exists());
}

/// A person takes the policy away while the start is still to come.
#[test]
fn a_policy_that_a_person_took_away_wins_over_what_was_written_down() {
    let linux = Linux::new();
    linux.record(State::Stable);
    let ours = linux.container("b1", "dreamference-matrix", "always");
    change(&ours, "config.v2.json", |config| {
        config["Image"] = "sha256:one".into();
        config["State"]["Running"] = true.into();
    });
    linux
        .machine()
        .keep_containers(&linux.layout(), &linux.generation("0.9.13"))
        .unwrap();
    // The update stops it, so only the policy is the choice of a person.
    docker(&["stop", "b1"]).unwrap();
    linux.goes_to(&linux.generation("new"), "0.9.13");
    docker(&["update", "--restart=no", "b1"]).unwrap();
    linux.machine().start_containers().unwrap();
    assert_eq!(STARTED.take(), Vec::<String>::new());
    assert!(!linux.layout().state.join("containers.wanted").exists());
}

/// `names` ran when they were written down, and the version is back.
fn wait_for_their_start(linux: &Linux, names: &[(&str, &str)], restart: &str) -> Vec<PathBuf> {
    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    linux.record(State::Stable);
    let folders = names.iter().map(|(id, name)| {
        let folder = linux.container(id, name, "no");
        change(&folder, "config.v2.json", |config| {
            config["Image"] = "sha256:one".into();
            config["Config"]["Labels"] = serde_json::json!({"ragon.restart": restart});
            config["State"]["Running"] = true.into();
        });
        folder
    });
    let folders = folders.collect();
    linux
        .machine()
        .keep_containers(&linux.layout(), &linux.generation("0.9.13"))
        .unwrap();
    linux.goes_to(&linux.generation("new"), "0.9.13");
    folders
}

const TWO: [(&str, &str); 2] = [("b1", "dreamference-matrix"), ("b2", "dreamference-stt")];

/// The guard against a full memory stops the second container while the first one starts.
fn stops_the_second_meanwhile(linux: &Linux) {
    let stops = linux.layout().state.join("containers.stopped");
    MEANWHILE_START.set(Some(Box::new(move || {
        fs::write(stops, "dreamference-stt 2026-12-24T08:00:00Z\n").unwrap();
    })));
}

/// #2022: the guard against a full memory, or a person, stops the second container while the first one is put
/// back. The same in the ordinary start and in the undo.
#[test]
fn a_stop_while_another_container_starts_is_kept() {
    let first = (vec![TWO[0].1.to_string()], Ok(()));
    let linux = Linux::new();
    wait_for_their_start(&linux, &TWO, "always");
    stops_the_second_meanwhile(&linux);
    assert_eq!(linux.started(), first);
    assert!(!linux.layout().state.join("containers.wanted").exists());

    for undo in [false, true] {
        for by_a_person in [false, true] {
            let linux = Linux::new();
            linux.record(State::Stable);
            for (id, name) in TWO {
                linux.container(id, name, "always");
            }
            linux.machine().prepare_rescue(&linux.layout()).unwrap();
            linux.machine().guard_starts(true).unwrap();
            if by_a_person {
                MEANWHILE_START.set(Some(Box::new(|| {
                    docker(&["stop", "b2"]).unwrap();
                })));
            } else {
                stops_the_second_meanwhile(&linux);
            }
            STARTED.take();
            if undo {
                linux.leave().unwrap();
            } else {
                linux.machine().start_containers().unwrap();
            }
            assert_eq!(STARTED.take(), first.0, "{undo} {by_a_person}");
        }
    }
}

/// #2024: the run is killed when Docker has done the last start that the policy allows, and before that is settled.
#[test]
fn a_start_counts_although_the_run_was_killed_after_it() {
    let killed = |linux: &Linux| {
        MEANWHILE_START.set(Some(Box::new(|| panic!("killed"))));
        let run = std::panic::AssertUnwindSafe(|| linux.started());
        std::panic::catch_unwind(run).unwrap_err();
    };
    let fails = |folder: &Path| {
        change(folder, "config.v2.json", |config| {
            config["State"]["Running"] = false.into();
            config["State"]["ExitCode"] = 1.into();
        });
    };
    let quiet = (vec![], Ok(()));
    for pending in [true, false] {
        let linux = Linux::new();
        linux.machine().prepare_rescue(&linux.layout()).unwrap();
        linux.record(State::Stable);
        let ours = linux.container("b1", "dreamference-matrix", "no");
        change(&ours, "config.v2.json", |config| {
            config["Image"] = "sha256:one".into();
            config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "on-failure:2"});
            config["RestartCount"] = 1.into();
        });
        if pending {
            linux
                .machine()
                .keep_containers(&linux.layout(), &linux.generation("0.9.13"))
                .unwrap();
            linux.goes_to(&linux.generation("new"), "0.9.13");
        }
        killed(&linux);
        fails(&ours);
        assert_eq!(linux.started(), quiet, "{pending}");
        assert_eq!(linux.started(), quiet, "{pending}");
        // A person begins anew.
        docker(&["start", "b1"]).unwrap();
        fails(&ours);
        assert_eq!(linux.started().0, ["dreamference-matrix"], "{pending}");
    }

    // One that was made again takes its count along.
    let linux = Linux::new();
    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    let folder = replaced_server(&linux, |server| {
        change(server, "hostconfig.json", |host| {
            host["RestartPolicy"] =
                serde_json::json!({"Name": "on-failure", "MaximumRetryCount": 2});
        });
        change(server, "config.v2.json", |config| {
            config["RestartCount"] = 1.into();
        });
    });
    killed(&linux);
    fails(&folder.join("new-dreamference-vllm-8000"));
    assert_eq!(linux.started(), quiet);
}

/// #2024: killed before Docker was asked, or refused by it, nothing has started, so nothing counts.
#[test]
fn a_start_that_never_came_counts_for_nothing() {
    let linux = Linux::new();
    linux.record(State::Stable);
    let ours = linux.container("b1", "dreamference-matrix", "on-failure:1");
    linux.machine().guard_starts(true).unwrap();
    let image = |image: &str| {
        change(&ours, "config.v2.json", |config| {
            config["Image"] = image.into();
        });
    };
    image("gone");
    linux.started().1.unwrap_err();
    image("sha256:one");
    let tries = linux.layout().state.join("containers.tries");
    let begun = serde_json::json!({"b1": {"started": "2026-12-24T01:00:00.123456789Z", "count": 0, "begun": true}});
    fs::write(&tries, begun.to_string()).unwrap();
    assert_eq!(linux.started().0, ["dreamference-matrix"]);
    change(&ours, "config.v2.json", |config| {
        config["State"]["ExitCode"] = 1.into();
    });
    assert_eq!(linux.started(), (vec![], Ok(())));
}

/// #4156: the list of a version cannot be written. That is said before anything of the version is started.
#[test]
fn a_list_that_cannot_be_written_is_an_error_of_its_own() {
    let linux = Linux::new();
    let wanted = waits_for_its_start(&linux);
    fs::remove_file(&wanted).unwrap();
    fs::create_dir(&wanted).unwrap();
    fs::write(wanted.join("in-the-way"), "").unwrap();
    let (layout, new) = (linux.layout(), linux.generation("new"));
    let why = linux.machine().hand_over(&layout, &new).unwrap_err();
    assert!(why.contains("containers.wanted"), "{why}");
    assert_eq!(STARTED.take(), Vec::<String>::new());
    fs::remove_dir_all(&wanted).unwrap();
    linux.machine().hand_over(&layout, &new).unwrap();
    assert_eq!(linux.started().0, ["dreamference-matrix"]);
}

/// The version that was left has made a container that the other one does not know. That it stays down is on the
/// disk before the record lets anything start.
#[test]
fn what_stays_down_is_on_the_disk_before_the_version_is_back() {
    let linux = Linux::new();
    linux.machine().prepare_rescue(&linux.layout()).unwrap();
    linux.record(State::Stable);
    let old = linux.generation("0.9.13");
    linux
        .machine()
        .keep_containers(&linux.layout(), &old)
        .unwrap();
    let more = linux.container("d5", "dreamference-more", "no");
    change(&more, "config.v2.json", |config| {
        config["Config"]["Labels"] = serde_json::json!({"ragon.restart": "always"});
    });
    FLUSHED.take();
    linux.goes_to(&old, "new");
    let stops = linux.layout().state.join("containers.stopped");
    let text = fs::read(&stops).unwrap();
    assert!(String::from_utf8_lossy(&text).contains("dreamference-more"));
    assert_eq!(FLUSHED.take().get(&stops), Some(&text));
    assert_eq!(linux.started(), (vec![], Ok(())));
}

/// The server `b1`, with these arguments, at the moment when its version is left.
fn keeps(linux: &Linux, arguments: &[&str], environment: &[&str]) -> Result<Vec<String>> {
    change(
        &linux.base().join("docker/containers/b1"),
        "config.v2.json",
        |config| {
            config["Config"]["Cmd"] = serde_json::json!(arguments);
            config["Config"]["Env"] = serde_json::json!(environment);
        },
    );
    let (layout, old) = (linux.layout(), linux.generation("old"));
    linux.machine().keep_containers(&layout, &old)?;
    let launch = linux.machine().kept_launch(&layout, &old)?.unwrap();
    let models = launch.models.into_iter();
    Ok(models
        .map(|model| format!("{} {}", model.name, model.revision))
        .collect())
}

/// #4157: the revision is read in the model cache and nowhere else. A cache that is a link to another disk is one.
#[test]
fn the_revision_of_a_model_is_read_only_in_its_cache() {
    let linux = Linux::new();
    linux.record(State::Stable);
    server(&linux, "b1");
    let hub = linux.base().join("hub");
    let elsewhere = linux.base().join("another-disk");
    fs::rename(&hub, &elsewhere).unwrap();
    symlink(&elsewhere, &hub).unwrap();
    let kept = || keeps(&linux, &["serve", "b/named"], &[]);
    assert_eq!(kept(), Ok(vec!["b/named r3".to_string()]));

    let refuses = |what: &str| {
        let why = kept().unwrap_err();
        assert!(
            why.contains("b--named") || why.contains("b/named"),
            "{what}: {why}"
        );
        assert!(!why.contains("harmless-fixture"), "{what}: {why}");
        assert!(
            !linux
                .layout()
                .state
                .join("saved/old/containers.json")
                .exists()
        );
    };
    fs::remove_dir_all(linux.layout().state.join("saved/old")).unwrap();
    let outside = linux.base().join("outside");
    fs::create_dir_all(outside.join("refs")).unwrap();
    fs::write(outside.join("refs/main"), "harmless-fixture\n").unwrap();
    let model = elsewhere.join("models--b--named");
    let main = model.join("refs/main");

    // By the file, by its folder, and by the folder of the model.
    fs::remove_file(&main).unwrap();
    symlink(outside.join("refs/main"), &main).unwrap();
    refuses("the file");
    fs::remove_dir_all(model.join("refs")).unwrap();
    symlink(outside.join("refs"), model.join("refs")).unwrap();
    refuses("its folder");
    fs::rename(&model, linux.base().join("aside")).unwrap();
    symlink(&outside, &model).unwrap();
    refuses("the model");
    fs::remove_file(&model).unwrap();
    fs::rename(linux.base().join("aside"), &model).unwrap();
    // A plain file in its place, which names nothing that is there.
    fs::remove_file(model.join("refs")).unwrap();
    fs::create_dir(model.join("refs")).unwrap();
    fs::write(&main, "harmless-fixture\n").unwrap();
    refuses("no such revision");
    fs::write(&main, "r3").unwrap();
    assert_eq!(kept(), Ok(vec!["b/named r3".to_string()]));
}

/// A repository in a data mount cannot supply a revision for the server's cache.
#[test]
fn a_repository_requires_the_configured_cache_mount() {
    let linux = Linux::new();
    linux.record(State::Stable);
    let folder = server(&linux, "b1");
    let hub = linux.base().join("hub");
    let empty = linux.base().join("empty");
    fs::create_dir(&empty).unwrap();
    change(&folder, "hostconfig.json", |host| {
        host["Binds"] = serde_json::json!([
            format!("{}:/data:ro", hub.display()),
            format!("{}:/root/.cache/huggingface/hub:ro", empty.display()),
        ]);
    });
    let why = keeps(&linux, &["serve", "b/named"], &[]).unwrap_err();
    assert!(why.contains("b/named"), "{why}");
    assert!(
        !linux
            .layout()
            .state
            .join("saved/old/containers.json")
            .exists()
    );
    let configured = ["HF_HOME=/unused", "HF_HUB_CACHE=/data"];
    assert_eq!(
        keeps(&linux, &["serve", "b/named"], &configured),
        Ok(vec!["b/named r3".into()])
    );
    change(&folder, "hostconfig.json", |host| {
        host["Binds"] = serde_json::json!([format!("{}:/data:ro", linux.base().display())]);
        host["Mounts"] =
            serde_json::json!([{"Type":"volume", "Source":"cache", "Target":"/data/hub"}]);
    });
    let why = keeps(&linux, &["serve", "b/named"], &["HF_HUB_CACHE=/data/hub"]).unwrap_err();
    assert!(why.contains("b/named"), "{why}");
}

/// #4158: a model that the server needs and that is in no cache here refuses, however the arguments say it.
#[test]
fn a_model_that_is_not_there_refuses_before_the_version_is_left() {
    let linux = Linux::new();
    linux.record(State::Stable);
    let folder = server(&linux, "b1");
    let needs: [(&[&str], &[&str]); 9] = [
        (&["serve", "c/none"], &[]),
        (&["--model", "c/none"], &["HF_HUB_OFFLINE=0"]),
        (&["--model=c/none"], &[]),
        (&["--model-path", "c/none", "--revision", "r1"], &[]),
        (&["serve", "b/named", "--revision", "r9"], &[]),
        (&["serve", "b/named", "--draft-model", "c/none"], &[]),
        (
            &[
                "serve",
                "b/named",
                "--speculative-config",
                "{\"model\": \"c/none\"}",
            ],
            &[],
        ),
        (&["--model", "/elsewhere/models--c--none/snapshots/r1"], &[]),
        (&["service.py"], &["DREAMFERENCE_DIFFUSION_MODEL_ID=c/none"]),
    ];
    for (arguments, environment) in needs {
        let why = keeps(&linux, arguments, environment).unwrap_err();
        let name = if arguments.contains(&"r9") {
            "b/named"
        } else {
            "c/none"
        };
        assert!(
            why.contains("dreamference-vllm-8000") && why.contains(name),
            "{arguments:?}: {why}"
        );
    }
    let drafter = "{\"model\": \"a/drafter\", \"revision\": \"r7\"}";
    let both = [
        "serve",
        "b/named",
        "--revision=r3",
        "--speculative-config",
        drafter,
    ];
    let both = keeps(&linux, &both, &[]);
    assert_eq!(both, Ok(vec!["b/named r3".into(), "a/drafter r7".into()]));

    // What is no model of this machine: a name that is served, a word with a slash, and a model of another server.
    let words = [
        "serve",
        "b/named",
        "--served-model-name",
        "c/none",
        "text/plain",
    ];
    assert_eq!(keeps(&linux, &words, &[]), Ok(vec!["b/named r3".into()]));
    // One that stays down keeps no version from being left, and it never asks a hub.
    docker(&["stop", "b1"]).unwrap();
    assert_eq!(
        keeps(&linux, &["--model", "c/none"], &["HF_HUB_OFFLINE=0"]),
        Ok(vec![])
    );
    let list = json(&linux.layout().state.join("saved/old"), "containers.json");
    let made = &list["containers"]["dreamference-vllm-8000"];
    assert_eq!(
        made["create"]["Env"],
        serde_json::json!(["HF_HUB_OFFLINE=1"])
    );
    // What it needs is written down all the same, and its version cannot come back without that.
    let words = ["serve", "b/named", "--revision", "harmless-fixture"];
    assert_eq!(
        keeps(&linux, &words, &[]),
        Ok(vec!["b/named harmless-fixture".into()])
    );
    let saved = fs::read(linux.layout().state.join("saved/old/containers.json")).unwrap();
    docker(&["start", "b1"]).unwrap();

    // A named volume proves neither the presence nor the revision of the model.
    change(&folder, "hostconfig.json", |host| {
        host["Binds"] = serde_json::json!(["images-cache:/app/.cache"]);
    });
    for (args, env) in [
        (vec!["--model-id", "c/none"], vec![]),
        (vec!["service.py"], vec!["VISION_MODEL=c/none"]),
        (
            vec!["--speculative-config", r#"{"model":"c/none"}"#],
            vec![],
        ),
        (
            vec![
                "--model",
                "/app/.cache/huggingface/hub/models--c--none/snapshots/r1",
            ],
            vec![],
        ),
    ] {
        let why = keeps(&linux, &args, &env).unwrap_err();
        assert!(why.contains("c/none"), "{args:?} {env:?}: {why}");
    }
    docker(&["stop", "b1"]).unwrap();
    assert_eq!(keeps(&linux, &["--model-id", "c/none"], &[]), Ok(vec![]));
    let list = json(&linux.layout().state.join("saved/old"), "containers.json");
    assert_eq!(
        list["containers"]["dreamference-vllm-8000"]["create"]["Env"],
        serde_json::json!(["HF_HUB_OFFLINE=1"])
    );
    docker(&["start", "b1"]).unwrap();

    let old = linux.generation("old");
    let list = linux.layout().state.join("saved/old/containers.json");
    fs::write(list, saved).unwrap();
    linux.machine().guard_starts(true).unwrap();
    fs::remove_dir_all(&folder).unwrap();
    linux.goes_to(&old, "0.9.13");
    let (started, said) = linux.started();
    let said = said.unwrap_err();
    assert!(
        started.is_empty() && said.contains("model b/named is not complete"),
        "{said}"
    );
    assert!(!said.contains("harmless-fixture"), "{said}");
}

/// Docker makes what a list says, with every right. One that a user could have written is not read, and the lock
/// stays as it was.
#[test]
fn a_list_of_containers_that_a_user_could_have_written_is_refused() {
    fn no_wanted(path: &Path) -> Result<()> {
        match path.ends_with("containers.wanted") {
            true => Err(format!("{} is open", path.display())),
            false => there(path),
        }
    }
    fn no_kept(path: &Path) -> Result<()> {
        match path.components().any(|part| part.as_os_str() == "saved") {
            true => Err(format!("{} is open", path.display())),
            false => there(path),
        }
    }
    let linux = Linux::new();
    let wanted = waits_for_its_start(&linux);
    let (layout, base) = (linux.layout(), linux.base());
    let lock = layout.state.join("containers.lock");
    fs::write(&lock, "as it was").unwrap();
    let before = fs::read(&wanted).unwrap();
    let (code, said) = by_hand(&linux, no_wanted, &|machine| replaced(&base, machine));
    assert!(
        code == 1 && said.contains("containers.wanted is open"),
        "{said}"
    );
    let machine = |trusted| Machine {
        trusted,
        ..linux.machine()
    };
    let (old, new) = (linux.generation("0.9.13"), linux.generation("new"));
    let mut open = machine(no_wanted as fn(&Path) -> Result<()>);
    for why in [
        open.start_containers().unwrap_err(),
        open.keep_containers(&layout, &old).unwrap_err(),
        open.hand_over(&layout, &new).unwrap_err(),
    ] {
        assert!(why.contains("containers.wanted is open"), "{why}");
    }
    assert_eq!(fs::read_to_string(&lock).unwrap(), "as it was");
    let mut open = machine(no_kept);
    for why in [
        open.kept_launch(&layout, &old).unwrap_err(),
        open.hand_over(&layout, &new).unwrap_err(),
    ] {
        assert!(why.contains("containers.json is open"), "{why}");
    }
    assert_eq!(fs::read(&wanted).unwrap(), before);
    assert_eq!(STARTED.take(), Vec::<String>::new());
}

/// With a real Docker, which has no other container of ours: only in a machine made for it, as root. The return
/// is interrupted when the other container is gone, then the set-up is undone.
#[test]
#[ignore = "needs a Docker of its own and root: DOCKER_IMAGE names an image with a volume at /state"]
fn a_real_docker_gives_the_volume_back_after_an_interrupted_return() {
    fn stops_at_make(args: &[&str]) -> Result<String> {
        if args[0] == "make" {
            return Err("interrupted".into());
        }
        real(args)
    }
    fn real(args: &[&str]) -> Result<String> {
        let folders = Folders {
            generations: PathBuf::new(),
            state: PathBuf::new(),
        };
        (Machine::new(&folders, &Place::new(Installed::default(), None)).docker_tool)(args)
    }
    let image = std::env::var("DOCKER_IMAGE").unwrap();
    let linux = Linux::new();
    let data = Machine::new(&linux.folders, &linux.place).docker;
    let machine = |docker_tool| Machine {
        docker: data.clone(),
        docker_tool,
        ..linux.machine()
    };
    let name = "dreamference-real";
    let said = |args: &[&str]| real(args).unwrap().trim().to_string();
    let run = || {
        let label = "ragon.restart=unless-stopped";
        said(&[
            "run",
            "-d",
            "--restart=no",
            "--label",
            label,
            "--name",
            name,
            &image,
        ])
    };
    assert_eq!(said(&["ps", "-aq"]), "", "this Docker is in use");
    linux.record(State::Stable);
    machine(real).prepare_rescue(&linux.layout()).unwrap();
    let old = run();
    said(&["exec", name, "/bin/sh", "-c", "echo kept > /state/mark"]);
    let layout = linux.layout();
    let id = linux.generation("0.9.13");
    machine(real).keep_containers(&layout, &id).unwrap();
    said(&["stop", "-t", "0", name]);
    said(&["rm", name]);
    let other = run();
    machine(real).hand_over(&layout, &id).unwrap();

    let why = machine(stops_at_make).start_containers().unwrap_err();
    assert!(why.contains("interrupted"), "{why}");
    assert_eq!(said(&["ps", "-aq"]), "");
    fs::remove_file(layout.record()).unwrap();
    machine(real).start_containers().unwrap();
    let now = said(&[
        "inspect",
        "--format",
        "{{.Id}} {{.State.Running}} {{.HostConfig.RestartPolicy.Name}}",
        name,
    ]);
    assert!(now.ends_with(" true unless-stopped"), "{now}");
    assert!(!now.starts_with(&old) && !now.starts_with(&other));
    assert_eq!(
        said(&[
            "exec",
            name,
            "/bin/sh",
            "-c",
            "read a < /state/mark; echo $a"
        ]),
        "kept"
    );
    said(&["rm", "-f", "-v", name]);
}
