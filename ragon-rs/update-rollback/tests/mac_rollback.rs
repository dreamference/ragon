//! A rollback of a Mac by `ragon-rescue` alone (case B8, tracker #1252), and the whole way from the set-up
//! to it (tracker #217): real files, locks and programs; only launchd is replaced, and where the set-up
//! needs root, the fence and the restart.
#![cfg(unix)]

mod not_root;

use not_root::{NotRoot, with_release};
use ragon_update_rollback::machine::{Machine, Place};
use ragon_update_rollback::*;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const NODE: &str = "ai.dreamference.ragon-node";
const SEARCH: &str = "ai.dreamference.ragon-search";
const OLD: &str = "0.9.12";
const NEW: &str = "0.9.13";

/// What launchd has loaded: the definition and the process of each service.
#[derive(Default)]
struct Launchd {
    loaded: BTreeMap<String, Child>,
    off: Vec<String>,
    asked: Vec<String>,
}

impl Drop for Launchd {
    fn drop(&mut self) {
        for child in self.loaded.values_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

thread_local! {
    static LAUNCHD: RefCell<Launchd> = RefCell::default();
}

fn launchctl(args: &[&str]) -> Result<String> {
    LAUNCHD.with_borrow_mut(|launchd| {
        launchd.asked.push(args.join(" "));
        let missing = || Err("Bad request.\nCould not find service in domain for system".into());
        match args {
            ["enable", _] => Ok(String::new()),
            ["print-disabled", "system"] => Ok(launchd
                .off
                .iter()
                .map(|label| format!("\t\"{label}\" => disabled\n"))
                .collect()),
            ["print", target] => match launchd.loaded.get_mut(*target) {
                None => missing(),
                Some(child) => Ok(match child.try_wait().unwrap() {
                    None => format!(
                        "{target} = {{\n\tstate = running\n\tpid = {}\n}}",
                        child.id()
                    ),
                    Some(_) => format!("{target} = {{\n\tstate = not running\n}}"),
                }),
            },
            ["bootout", target] => match launchd.loaded.remove(*target) {
                None => missing(),
                Some(mut child) => {
                    child.kill().unwrap();
                    child.wait().unwrap();
                    Ok(String::new())
                }
            },
            ["bootstrap", "system", file] => {
                let label = Path::new(file).file_stem().unwrap().to_str().unwrap();
                let args = command_line(Path::new(file));
                let child = Command::new(&args[0])
                    .args(&args[1..])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .spawn()
                    .unwrap();
                launchd.loaded.insert(format!("system/{label}"), child);
                Ok(String::new())
            }
            _ => Err(format!("launchctl {args:?}")),
        }
    })
}

fn command_line(file: &Path) -> Vec<String> {
    let text = fs::read_to_string(file).unwrap();
    let list = text.split_once("<array>").unwrap().1;
    let list = list.split_once("</array>").unwrap().0;
    let words = list.split("<string>").skip(1);
    words
        .map(|word| word.split_once("</string>").unwrap().0.to_string())
        .collect()
}

struct Mac {
    root: tempfile::TempDir,
    folders: Folders,
    place: Place,
}

impl Mac {
    /// A node whose programs and services stand where install.sh puts them.
    fn installed(ragon: impl Fn(&Path) -> String, rescue: impl Fn(&Path) -> String) -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap();
        for folder in [
            "node/bin",
            "client",
            "daemons",
            "state",
            "generations",
            "jobs",
        ] {
            fs::create_dir_all(base.join(folder)).unwrap();
        }
        let folders = Folders {
            generations: base.join("generations"),
            state: base.join("state"),
        };
        for program in ["node/bin/ragon", "client/ragon"] {
            script(&base.join(program), &ragon(&base));
        }
        script(&base.join("client/ragon-rescue"), &rescue(&base));
        let config = base.join("home/.config/dreamference/config.toml");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(&config, "[features]\nupdate_rollback = true\n").unwrap();
        let installed = Installed {
            client: Some(base.join("client")),
            node: Some(base.join("node")),
            ..Installed::default()
        };
        let mac = Self {
            folders,
            place: Place::new(installed, Some(config)),
            root,
        };
        let ragon = base.join("node/bin/ragon").display().to_string();
        let jobs = base.join("jobs").display().to_string();
        mac.define(
            NODE,
            &[&ragon, "server", "run", "--jobs-dir", &jobs, "--", "engine"],
        );
        mac.define(SEARCH, &[&ragon, "search"]);
        mac
    }

    /// A node of the version `NEW` that was updated from `OLD`, and whose services run.
    fn new() -> Self {
        let mac = Self::installed(|_| "exit 1".into(), |_| "exit 1".into());
        let base = mac.base();
        let layout = mac.layout();
        let kept = |version: &str| {
            let source = base.join("unpacked").join(version);
            for part in ["client", "node"] {
                fs::create_dir_all(source.join(part)).unwrap();
                script(&source.join(part).join("ragon"), &program(version, &base));
            }
            let stores = known_stores();
            build(
                &layout,
                version,
                version,
                &source,
                &Launch::default(),
                &stores,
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
        mac.write(&record);
        // The update saved the files that belong to no version; here there were none.
        let saved = base.join("state/saved").join(OLD);
        fs::create_dir_all(&saved).unwrap();
        fs::write(saved.join("index.json"), "[]").unwrap();
        mac.machine().prepare_rescue(&layout).unwrap();
        mac.machine().guard_starts(true).unwrap();
        // launchd starts the real entry of a service, on this test's folders.
        let line = format!("exec {} {} \"$@\"", fixture().display(), base.display());
        fs::remove_file(mac.folders.rescue()).unwrap();
        script(&mac.folders.rescue(), &line);
        for label in [NODE, SEARCH] {
            mac.load(label);
        }
        mac.until(|| mac.runs() == [(NODE, NEW), (SEARCH, NEW)]);
        mac
    }

    fn base(&self) -> PathBuf {
        self.root.path().canonicalize().unwrap()
    }

    fn layout(&self) -> Layout {
        Layout {
            reserve_bytes: 4096,
            ..self.place.layout(&self.folders)
        }
    }

    fn machine(&self) -> Machine<'_> {
        let daemons = self.base().join("daemons");
        replaced(daemons, Machine::new(&self.folders, &self.place))
    }

    fn define(&self, label: &str, args: &[&str]) {
        let args: String = args
            .iter()
            .map(|arg| format!("<string>{arg}</string>"))
            .collect();
        let home = self.base().join("node-home");
        let text = format!(
            "<plist version=\"1.0\">\n<dict>\n<key>Label</key>\n<string>{label}</string>\n<key>ProgramArguments</key>\n<array>{args}</array>\n<key>EnvironmentVariables</key>\n<dict>\n<key>HOME</key>\n<string>{}</string>\n</dict>\n</dict>\n</plist>\n",
            home.display()
        );
        fs::write(self.definition(label), text).unwrap();
    }

    fn definition(&self, label: &str) -> PathBuf {
        self.base().join("daemons").join(format!("{label}.plist"))
    }

    fn load(&self, label: &str) {
        let file = self.definition(label);
        launchctl(&["bootstrap", "system", file.to_str().unwrap()]).unwrap();
    }

    fn write(&self, record: &Record) {
        let bytes = serde_json::to_vec(record).unwrap();
        atomic_write(&self.layout().record(), &bytes).unwrap();
    }

    fn record(&self) -> Record {
        Record::read(&self.layout()).unwrap().unwrap()
    }

    fn ask(&self, args: &[&str]) -> (i32, String) {
        let daemons = self.base().join("daemons");
        let mut out = Vec::new();
        let mut io = cli::Io {
            input: &mut std::io::empty(),
            out: &mut out,
            terminal: false,
        };
        let code = rescue::run_on(
            &self.folders,
            |_| Ok(()),
            &|machine| replaced(daemons.clone(), machine),
            args,
            &mut io,
        );
        (code, String::from_utf8(out).unwrap())
    }

    /// The services that run, and the version of each.
    fn runs(&self) -> Vec<(&'static str, &'static str)> {
        let mut found = Vec::new();
        for label in [NODE, SEARCH] {
            let state = launchctl(&["print", &format!("system/{label}")]).unwrap_or_default();
            let Some((_, id)) = state.split_once("pid = ") else {
                continue;
            };
            let id = id.lines().next().unwrap();
            for version in [OLD, NEW] {
                if self.base().join(format!("ran-{version}-{id}")).exists() {
                    found.push((label, version));
                }
            }
        }
        found
    }

    fn until(&self, done: impl Fn() -> bool) {
        for _ in 0..200 {
            if done() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("still {:?}", self.runs());
    }

    fn switch(&self, name: &str) {
        fs::write(self.base().join(name), "").unwrap();
    }
}

fn replaced(daemons: PathBuf, machine: Machine<'_>) -> Machine<'_> {
    Machine {
        trusted: |_| Ok(()),
        entries: vec![daemons],
        tool: launchctl,
        patience: Duration::from_secs(6),
        ..machine
    }
}

/// `ragon` of a version. `dumb-<version>` is one whose node never answers, `dead-<version>` a client that
/// cannot start.
fn program(version: &str, base: &Path) -> String {
    let base = base.display();
    format!(
        "case \"$1 $2\" in\n\
         --version*) [ ! -e {base}/dead-{version} ] ;;\n\
         'server status') case \"$*\" in *engine*) exit 2;; esac; [ ! -e {base}/dumb-{version} ] ;;\n\
         *) : > {base}/ran-{version}-$$; exec sleep 600 ;;\n\
         esac"
    )
}

/// Written by another program: one that this test has open for writing cannot start while another test
/// forks.
fn script(path: &Path, text: &str) {
    let new = path.with_extension("new");
    let done = Command::new("sh")
        .args([
            "-c",
            "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\" && mv \"$2\" \"$3\"",
            "sh",
        ])
        .arg(format!("#!/bin/sh\n{text}\n"))
        .args([&new, path])
        .status();
    assert!(done.unwrap().success());
}

fn fixture() -> PathBuf {
    let tests = std::env::current_exe().unwrap();
    tests
        .ancestors()
        .map(|folder| folder.join("examples/start_fixture"))
        .find(|program| program.is_file())
        .expect("build the example first: cargo test runs it, cargo test --test does not")
}

const BACK: [&str; 2] = ["--rollback", "--yes"];

#[test]
fn it_goes_back_when_the_launcher_cannot_start() {
    let mac = Mac::new();
    mac.switch(&format!("dead-{NEW}"));
    let (code, out) = mac.ask(&["--rollback", "--check", "--json"]);
    let plan: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!((code, &plan["possible"]), (0, &true.into()), "{out}");
    assert_eq!(plan["stops"], serde_json::json!([NODE, SEARCH]));
    assert_eq!(plan["model_loads"], true);

    assert_eq!(
        mac.ask(&BACK),
        (0, "Done: the previous version is installed.\n".into())
    );
    let record = mac.record();
    assert_eq!(
        (record.state, &*record.installed.version),
        (State::Stable, OLD)
    );
    assert_eq!(mac.runs(), [(NODE, OLD), (SEARCH, OLD)]);
    // What the rollback needed for itself is gone.
    let left: Vec<_> = fs::read_dir(mac.layout().state.join("services"))
        .unwrap()
        .map(|item| item.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_none_or(|end| end != "plist" && end != "lock")
        })
        .collect();
    assert!(left.is_empty(), "{left:?}");
    let (code, out) = mac.ask(&BACK);
    assert!(code == 1 && out.contains("no previous version"), "{out}");
}

/// Tracker #217: two installed versions, from the first set-up to the way back.
#[test]
fn a_mac_is_set_up_updated_and_taken_back() {
    let mac = before_the_set_up();
    let (base, layout) = (mac.base(), mac.layout());
    let mut host = NotRoot::new(with_release(mac.machine(), OLD));
    let mut engine = set_up_until_the_restart(&mac, &layout, &mut host);
    assert_eq!(engine.resume(), Ok(Outcome::Adopted));
    for label in [NODE, SEARCH] {
        mac.load(label);
    }
    mac.until(|| mac.runs() == [(NODE, OLD), (SEARCH, OLD)]);
    let (code, out) = mac.ask(&BACK);
    assert!(code == 1 && out.contains("no previous version"), "{out}");

    let stage = engine.stage_update().unwrap();
    for part in ["client/ragon", "node/ragon"] {
        fs::remove_file(stage.folder.join(part)).unwrap();
        script(&stage.folder.join(part), &program(NEW, &base));
    }
    // Tracker #1867: the program that guards the starts comes with the version.
    let rescue = stage.folder.join("client/ragon-rescue");
    let newer = fs::read_to_string(&rescue).unwrap() + "# newer\n";
    fs::remove_file(&rescue).unwrap();
    fs::write(&rescue, &newer).unwrap();
    fs::set_permissions(&rescue, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let done = engine.install(stage, NEW, known_stores(), "test");
    assert_eq!(done, Ok(Outcome::Done));
    assert_eq!(mac.runs(), [(NODE, NEW), (SEARCH, NEW)]);
    assert_eq!(fs::read_to_string(mac.folders.rescue()).unwrap(), newer);
    assert_eq!(mac.record().previous.unwrap().version, OLD);

    assert_eq!(
        mac.ask(&BACK),
        (0, "Done: the previous version is installed.\n".into())
    );
    assert_eq!(mac.record().installed.version, OLD);
    assert_eq!(mac.runs(), [(NODE, OLD), (SEARCH, OLD)]);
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
    mac: &'a Mac,
    layout: &'a Layout,
    host: &'a mut NotRoot<'a>,
) -> Engine<'a, NotRoot<'a>> {
    for label in [NODE, SEARCH] {
        mac.load(label);
    }
    mac.until(|| mac.runs() == [(NODE, OLD), (SEARCH, OLD)]);
    let mut engine = Engine {
        layout,
        host,
        enabled: true,
    };
    assert_eq!(engine.adopt(&adoption()), Ok(Outcome::Restart));
    // Every service ends.
    LAUNCHD.take();
    engine.host.boot = "after";
    engine
}

/// A Mac before its set-up. The boot job is asked by the test itself, so the one that launchd starts does
/// nothing.
fn before_the_set_up() -> Mac {
    let rescue = |base: &Path| {
        format!(
            "[ \"$1\" = --resume ] && exit 0\nexec {} {} \"$@\"",
            fixture().display(),
            base.display()
        )
    };
    Mac::installed(|base| program(OLD, base), rescue)
}

fn end(label: &str) {
    LAUNCHD.with_borrow_mut(|launchd| {
        let child = launchd.loaded.get_mut(&format!("system/{label}")).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
    });
}

/// Neither the launcher nor what a program says about itself shows this: only the search is of another
/// version.
#[test]
fn a_mixture_of_two_versions_is_not_set_up() {
    let mac = before_the_set_up();
    let (base, layout) = (mac.base(), mac.layout());
    let search = base.join("client/ragon-search");
    script(&search, "echo of this version");
    for label in [NODE, SEARCH] {
        mac.load(label);
    }
    mac.until(|| mac.runs() == [(NODE, OLD), (SEARCH, OLD)]);
    let defined = || [NODE, SEARCH].map(|label| fs::read(mac.definition(label)).unwrap());
    let before_it = defined();
    let release = with_release(mac.machine(), OLD);
    // First it was so all the time, then a writer comes after the first look.
    let write = move || script(&search, "echo of another version");
    let before: fn(&Path) -> Vec<PathBuf> = |folder| {
        let items = fs::read_dir(folder).unwrap();
        let mut items: Vec<_> = items.map(|item| item.unwrap().path()).collect();
        items.sort();
        items
    };
    let generations = before(&mac.folders.generations);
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
            why.contains("ragon-search is not of version 0.9.12"),
            "{look}: {why}"
        );
        assert_eq!(
            why.contains("Nothing was changed"),
            look == "old paths" && !cfg!(target_os = "linux"),
            "{why}"
        );
        assert!(!layout.record().exists(), "{look}");
        assert_eq!(defined(), before_it, "{look}");
        let left = before(&mac.folders.generations);
        let rescue = |path: &&PathBuf| !path.ends_with(mac.folders.rescue().file_name().unwrap());
        assert!(
            left.iter()
                .filter(rescue)
                .eq(generations.iter().filter(rescue)),
            "{look}: {left:?}"
        );
        // The old programs run on, except for the one that was replaced.
        assert_eq!(mac.runs(), [(NODE, OLD), (SEARCH, OLD)]);
    }
}

/// Tracker #1980: what is compared is the copy, not what is still at the old paths.
#[test]
fn a_copied_plugin_mirror_of_another_version_is_refused_when_the_installed_one_is_gone() {
    let mac = before_the_set_up();
    let mirror = mac.base().join("plugins-mirror.tar.zst");
    fs::write(&mirror, "mirror of this version").unwrap();
    let layout = mac.layout();
    let mut host = NotRoot::new(with_release(mac.machine(), OLD));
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
    let layout = mac.layout();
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
    let mac = before_the_set_up();
    let layout = mac.layout();
    let mut host = NotRoot::new(with_release(mac.machine(), OLD));
    let mut engine = set_up_until_the_restart(&mac, &layout, &mut host);
    for label in [NODE, SEARCH] {
        mac.load(label);
    }
    mac.until(|| mac.runs() == [(NODE, OLD), (SEARCH, OLD)]);
    end(NODE);
    assert_eq!(engine.resume(), Ok(Outcome::Adopted));
    assert_eq!(mac.record().state, State::Stable);
    assert_eq!(mac.runs(), [(NODE, OLD), (SEARCH, OLD)]);
}

#[test]
fn an_old_version_that_no_longer_starts_gives_way_to_its_copy() {
    let mac = before_the_set_up();
    let (base, layout) = (mac.base(), mac.layout());
    let mut host = NotRoot::new(with_release(mac.machine(), OLD));
    let mut engine = set_up_until_the_restart(&mac, &layout, &mut host);
    // A writer from before the restart had replaced one of the programs.
    script(&base.join("node/bin/ragon"), "exit 1");
    for label in [NODE, SEARCH] {
        mac.load(label);
    }
    mac.until(|| mac.runs().is_empty());
    for _ in 0..2 {
        let Ok(Outcome::Kept(why)) = engine.resume() else {
            panic!("the copy is not in use")
        };
        assert!(
            why.contains(&format!("copy of version {OLD} runs")),
            "{why}"
        );
        assert_eq!(mac.record().state, State::Fallback);
        assert_eq!(mac.runs(), [(NODE, OLD), (SEARCH, OLD)]);
    }
}

#[test]
fn a_previous_version_that_does_not_answer_gives_way_to_the_installed_one() {
    let mac = Mac::new();
    mac.switch(&format!("dumb-{OLD}"));
    let (code, out) = mac.ask(&BACK);
    assert!(
        code == 1 && out.contains("failed its health check"),
        "{out}"
    );
    assert_eq!(mac.record().installed.version, NEW);
    assert_eq!(mac.runs(), [(NODE, NEW), (SEARCH, NEW)]);
}

#[test]
fn a_service_that_did_not_run_is_not_started() {
    let mac = Mac::new();
    launchctl(&["bootout", &format!("system/{SEARCH}")]).unwrap();
    assert_eq!(mac.ask(&BACK).0, 0);
    assert_eq!(mac.runs(), [(NODE, OLD)]);
}

#[test]
fn a_job_a_session_and_a_service_that_would_not_return_stop_it_first() {
    let mac = Mac::new();
    let before = mac.record();
    let refused = |word: &str| {
        let (code, out) = mac.ask(&BACK);
        assert!(code == 1 && out.contains(word), "{out}");
        assert_eq!(mac.runs(), [(NODE, NEW), (SEARCH, NEW)]);
        assert_eq!(mac.record().installed, before.installed);
        assert_eq!(mac.record().state, State::Stable);
        // The entries ask the record again, and not this rollback.
        LAUNCHD.with_borrow(|launchd| {
            assert!(!launchd.asked.iter().any(|line| line.starts_with("bootout")));
        });
    };
    let job = mac.base().join("jobs/1/record.json");
    fs::create_dir_all(job.parent().unwrap()).unwrap();
    fs::create_dir_all(mac.base().join("jobs/repos/one.git")).unwrap();
    for status in ["running", "queued"] {
        fs::write(&job, format!("{{\"status\": \"{status}\"}}")).unwrap();
        refused("job 1");
    }
    fs::write(&job, "torn").unwrap();
    refused("record.json");
    fs::write(&job, "{\"status\": \"done\"}").unwrap();

    // Somebody works in the old client; its program is no script.
    // It keeps its name: where one program is all of coreutils, as on Ubuntu 26.04, the name says which.
    let session = mac.base().join("client/sleep");
    // By another program: one that this test has open for writing cannot start while another test forks.
    let copied = Command::new("cp").arg("/bin/sleep").arg(&session).status();
    assert!(copied.unwrap().success());
    let mut person = Command::new(&session).arg("600").spawn().unwrap();
    let id = person.id().to_string();
    refused(&id);
    assert_eq!(
        person.try_wait().unwrap(),
        None,
        "the session ended by itself"
    );
    person.kill().unwrap();
    person.wait().unwrap();

    LAUNCHD.with_borrow_mut(|launchd| launchd.off.push(SEARCH.into()));
    refused("switched off");
    LAUNCHD.with_borrow_mut(|launchd| launchd.off.clear());
    assert_eq!(mac.ask(&BACK).0, 0);
}

#[test]
fn data_that_the_previous_version_cannot_read_stops_it() {
    let mac = Mac::new();
    let data = mac.base().join("home/.ragon");
    fs::create_dir_all(&data).unwrap();
    for (name, word) in [
        ("state_6.sqlite", "cannot read state in the format 6"),
        ("later_1.sqlite", "does not know the store later"),
    ] {
        fs::write(data.join(name), "").unwrap();
        let (code, out) = mac.ask(&BACK);
        assert!(code == 1 && out.contains(word), "{out}");
        fs::remove_file(data.join(name)).unwrap();
    }
    // The node's account has data of its own.
    let monitor = mac
        .base()
        .join("node-home/.local/share/dreamference/monitor/node");
    fs::create_dir_all(&monitor).unwrap();
    fs::write(monitor.join("later.sqlite"), "").unwrap();
    let (code, out) = mac.ask(&BACK);
    assert!(code == 1 && out.contains("monitor/later"), "{out}");
    assert_eq!(mac.runs(), [(NODE, NEW), (SEARCH, NEW)]);
    fs::remove_file(monitor.join("later.sqlite")).unwrap();
    fs::write(data.join("state_5.sqlite"), "").unwrap();
    assert_eq!(mac.ask(&BACK).0, 0);
}

#[test]
fn an_interrupted_rollback_starts_what_it_had_stopped() {
    let mac = Mac::new();
    let record = mac.record();
    // Loss of power after the stop: the record is held, and one service had not run before.
    for label in [NODE, SEARCH] {
        launchctl(&["bootout", &format!("system/{label}")]).unwrap();
    }
    let services = mac.layout().state.join("services");
    fs::write(services.join("stopped.json"), format!("[\"{NODE}\"]")).unwrap();
    fs::write(services.join("admitted"), OLD).unwrap();
    mac.write(&Record {
        state: State::Checking,
        operation: Some(Operation::Rollback),
        target: record.previous.clone(),
        ..record
    });
    // The admission of a program that is gone admits nothing.
    mac.load(NODE);
    std::thread::sleep(Duration::from_millis(1500));
    assert!(mac.runs().is_empty());

    assert_eq!(mac.ask(&["--resume"]).0, 0);
    assert_eq!(mac.record().installed.version, OLD);
    assert_eq!(mac.runs(), [(NODE, OLD)]);
}
