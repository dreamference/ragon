//! The local telemetry store's life in the supervisor (specs/DREAMFERENCE_OBSERVABILITY.md O1): it
//! runs while `[features] telemetry = true` stands in the config of the account the supervisor runs
//! as. The file is read again every [`RECHECK`], so the switch needs no restart. The engine never
//! waits for it: a store that cannot start is one line in the log and is tried again.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use ragon_log::telemetry;
use ragon_telemetry_store::{Keeper, WHILE_IT_STOPS};

use crate::telemetry_export::{self, Exporter};

/// How often the switch is read.
pub const RECHECK: Duration = Duration::from_secs(5);
/// How often a store that runs is looked at: the exporter waits for its lines.
const WHILE_IT_RUNS: Duration = Duration::from_secs(1);

/// ragon-serve's flag that names the store's endpoint. The engines of the Mac and Windows nodes are
/// started without it: their pinned builds do not take it.
const ENGINE_FLAG: &str = "--telemetry";

/// Names the `config.toml` of a Windows node's service, whose state folder is `state_dir`: the one in the
/// web home beside it, which the `web` sidecar is started with (`--node-home {data_dir}`) and which Admin
/// therefore reads. The service's own profile holds none.
pub fn use_node_config(state_dir: &std::path::Path) {
    telemetry::use_home(crate::node_home::web_home(state_dir).join(".ragon"));
}

/// Whether the switch is on now, in the config of the account this process runs as.
pub fn on() -> bool {
    telemetry::default_config().is_some_and(|config| telemetry::enabled_in(&config))
}

/// How long a supervisor that ends waits for the store: its time to stop, and its end by force.
const LAST_WAIT: Duration = Duration::from_millis(2500);

/// The thread that alone follows the switch and holds the store and the exporter: a file, a log or a process
/// that is held there holds neither the engine nor its watchdog. Dropping this tells it to end.
pub struct Worker {
    tell: Sender<()>,
    /// Closed at the end of the thread, also at that by a panic, after the store's leash.
    ended: Receiver<()>,
}

impl Worker {
    pub fn start(lifecycle: Lifecycle, say: impl Fn(&str) + Send + 'static) -> std::io::Result<Worker> {
        let ((tell, told), (end, ended)) = (channel::<()>(), channel::<()>());
        std::thread::Builder::new().name("telemetry".into()).spawn(move || {
            // Dropped in the reverse order: the store's leash first.
            let _end = end;
            let mut lifecycle = lifecycle;
            let mut wait = Duration::ZERO;
            while told.recv_timeout(wait) == Err(RecvTimeoutError::Timeout) {
                wait = lifecycle.tick(Instant::now(), &say);
            }
            lifecycle.finish();
        })?;
        Ok(Worker { tell, ended })
    }

    /// Whether the thread is gone, which only a panic does before [`Worker::finish`].
    pub fn has_ended(&self) -> bool {
        self.ended.try_recv() == Err(TryRecvError::Disconnected)
    }

    /// For a supervisor that ends: a last word to the store, and its time to act on it.
    pub fn finish(self) {
        drop(self.tell);
        let _ = self.ended.recv_timeout(LAST_WAIT);
    }
}

/// The store and the exporter, or their absence, as the [`Worker`] holds them.
pub struct Lifecycle {
    /// The config file and the store's directory; `None` for an account without a home.
    place: Option<(PathBuf, PathBuf)>,
    store: Option<Keeper>,
    /// What the switch said when it was last read.
    on: bool,
    checked: Option<Instant>,
    /// Whether the engine was started with [`ENGINE_FLAG`]: one started without it sends no span.
    engine_sends: bool,
    /// The program that exports, beside this one; run only while `telemetry_export` is on too.
    program: Option<PathBuf>,
    exporter: Option<Exporter>,
    /// One that was ended and is not reaped: no other one starts before.
    leaving: Option<Exporter>,
    /// Whether the store served at the last tick: without it an exporter has nothing to send.
    served: bool,
    /// The last line said about the export, so that a restart does not say it again.
    export_said: Option<String>,
}

impl Lifecycle {
    /// `program`: the one that has the store's subcommand.
    fn new(program: Option<PathBuf>, place: Option<(PathBuf, PathBuf)>) -> Lifecycle {
        Lifecycle {
            store: program
                .zip(place.as_ref())
                .map(|(program, (_, dir))| Keeper::new(program, dir.clone())),
            place,
            on: false,
            checked: None,
            engine_sends: false,
            program: telemetry_export::beside_this_program(),
            exporter: None,
            leaving: None,
            served: false,
            export_said: None,
        }
    }

    /// For the config and the diagnostics directory of the account this process runs as.
    /// `engine`: the engine's command line.
    pub fn of_the_user(engine: &[String]) -> Lifecycle {
        // Asked once: the name of a program that an update has replaced no longer leads to it.
        let program = std::env::current_exe().ok();
        let place = telemetry::default_config().zip(telemetry::default_dir());
        let mut lifecycle = Lifecycle::new(program, place);
        lifecycle.engine_sends = engine.iter().any(|arg| arg == ENGINE_FLAG);
        lifecycle
    }

    /// Follows the switch, which is read at most once per [`RECHECK`], and hands on what was stored. Returns
    /// when it wants to be called again at the latest. Nothing here waits for the store or the exporter, and
    /// while the store stops nothing is read, started or said.
    pub fn tick(&mut self, now: Instant, say: &dyn Fn(&str)) -> Duration {
        let (Some((config, _)), Some(store)) = (&self.place, &mut self.store) else {
            return RECHECK;
        };
        let due = !store.stops() && self.checked.is_none_or(|at| now.duration_since(at) >= RECHECK);
        if due {
            self.checked = Some(now);
            let was_on = std::mem::replace(&mut self.on, telemetry::enabled_in(config));
            if self.on && !was_on && !self.engine_sends {
                say("telemetry: the engine runs without --telemetry: its requests leave no span");
            }
        }
        store.tick(self.on, now, say);
        let lines = store.take_lines();
        let (stops, wait) = (store.stops(), if store.runs() { WHILE_IT_RUNS } else { RECHECK });
        let serves = store.serves();
        let served = std::mem::replace(&mut self.served, serves);
        let reaped = self.leaving.as_mut().is_some_and(|exporter| !exporter.running());
        if reaped {
            self.leaving = None;
        }
        if !serves {
            self.end_exporter();
        } else if due || !served || reaped {
            self.export(say);
        }
        if let Some(exporter) = &self.exporter {
            exporter.give(lines);
        }
        if stops || self.leaving.is_some() { WHILE_IT_STOPS } else { wait }
    }

    /// Returns at once, and whether there was one. A later tick reaps it.
    fn end_exporter(&mut self) -> bool {
        let Some(mut exporter) = self.exporter.take() else {
            return false;
        };
        exporter.end();
        self.leaving = Some(exporter);
        true
    }

    /// Stops the store, then the exporter, and waits for the store no longer than its time to stop.
    fn finish(&mut self) {
        if let Some(store) = &mut self.store {
            store.stop(Instant::now());
        }
        self.end_exporter();
        if let Some(store) = &mut self.store {
            store.finish();
        }
    }

    /// Follows the export's switch while the store serves. With it off, or without a collector, there
    /// is no process.
    fn export(&mut self, say: &dyn Fn(&str)) {
        let tell = |said: &mut Option<String>, line: String| {
            if said.as_ref() != Some(&line) {
                say(&format!("telemetry export: {line}"));
                *said = Some(line);
            }
        };
        if let Some(exporter) = &mut self.exporter {
            exporter.says().for_each(|line| tell(&mut self.export_said, line));
        }
        let (Some((config, dir)), Some(program)) = (&self.place, &self.program) else {
            return;
        };
        if !telemetry::export_enabled_in(config) || !telemetry_export::collector_is_set(dir) {
            if self.end_exporter() {
                tell(&mut self.export_said, "off".into());
            }
            return;
        }
        if telemetry_export::waits_for_the_admin(dir) {
            self.end_exporter();
            tell(&mut self.export_said, "held: the air gap is not confirmed".into());
            return;
        }
        if self.leaving.is_some() || self.exporter.as_mut().is_some_and(Exporter::running) {
            return;
        }
        self.exporter = match Exporter::start(program) {
            Ok(exporter) => Some(exporter),
            Err(e) => {
                tell(&mut self.export_said, format!("not started: {e}"));
                None
            }
        };
    }
}

// The stand-in programs are shell scripts. `tests/telemetry_store.rs` runs the real store on every system.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::os::unix::fs::PermissionsExt;

    /// What the stand-in for the store says that it has stored.
    const STORED: &str = "a line of the store";

    /// A lifecycle in a folder of its own with a stand-in for the store, the lines it said, and its clock.
    struct Bench {
        home: PathBuf,
        lifecycle: Lifecycle,
        said: RefCell<Vec<String>>,
        now: Instant,
    }

    impl Bench {
        fn new(name: &str) -> Bench {
            // Short: a socket's path has a limit.
            let home = std::env::temp_dir().join(format!("rst-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir(&home).unwrap();
            let place = Some((home.join("config.toml"), home.join("telemetry")));
            // It counts its starts, and ends at once while there is a file `broken`.
            let at = home.display();
            let store = program(
                &home.join("store"),
                &format!(
                    "echo $1 $2 $3 >> {at}/starts\necho $$ > {at}/store-pid\nif [ -e {at}/broken ]; then echo it is broken >&2; exit 3; fi\n\
                     echo ready\necho {STORED}\nwhile read -r _; do :; done\n: > {at}/hung-up\n"
                ),
            );
            let mut lifecycle = Lifecycle::new(Some(store), place);
            lifecycle.engine_sends = true;
            Bench {
                home,
                lifecycle,
                said: RefCell::default(),
                now: Instant::now(),
            }
        }

        fn config(&self, text: &str) {
            std::fs::write(self.home.join("config.toml"), text).unwrap();
        }

        fn tick(&mut self) -> usize {
            self.now += RECHECK;
            let said = &self.said;
            self.lifecycle
                .tick(self.now, &|line| said.borrow_mut().push(line.to_string()));
            said.borrow().len()
        }

        /// Goes on until `what` is so.
        fn tick_until(&mut self, what: impl Fn(&Bench) -> bool) {
            let end = Instant::now() + Duration::from_secs(20);
            while !what(self) {
                assert!(Instant::now() < end, "not in time: {:?}", self.said.borrow());
                std::thread::sleep(Duration::from_millis(10));
                self.tick();
            }
        }

        fn said(&self, line: &str) -> usize {
            self.said.borrow().iter().filter(|said| *said == line).count()
        }

        fn starts(&self) -> usize {
            std::fs::read_to_string(self.home.join("starts")).map_or(0, |text| text.lines().count())
        }

        fn runs(&self) -> bool {
            self.lifecycle.store.as_ref().unwrap().runs()
        }
    }

    /// Makes a shell script that can be started.
    fn program(path: &std::path::Path, text: &str) -> PathBuf {
        std::fs::write(path, format!("#!/bin/sh\n{text}")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path.to_owned()
    }

    const ON: &str = "telemetry: on, stored on this machine";
    const OFF: &str = "telemetry: off";

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.home);
        }
    }

    #[test]
    fn with_the_switch_off_or_absent_nothing_is_started() {
        let mut b = Bench::new("off");
        assert_eq!(b.tick(), 0);
        b.config("[features]\ntelemetry = false\n");
        assert_eq!(b.tick(), 0);
        assert!(!b.runs() && b.starts() == 0 && !b.home.join("telemetry").exists());
    }

    #[test]
    fn the_store_follows_the_switch_without_a_restart() {
        let mut b = Bench::new("on");
        b.config("[features]\ntelemetry = true\n");
        b.tick_until(|b| b.said(ON) == 1);
        let started = std::fs::read_to_string(b.home.join("starts")).unwrap();
        assert_eq!(started, format!("telemetry-store --dir {}/telemetry\n", b.home.display()));
        assert_eq!(b.tick(), 1, "a running store is left alone");

        b.config("[features]\ntelemetry = false\n");
        b.tick_until(|b| b.said(OFF) == 1);
        assert!(!b.runs());

        b.config("[features]\ntelemetry = true\n");
        b.tick_until(|b| b.said(ON) == 2);
        assert_eq!((b.starts(), b.said.borrow().len()), (2, 3));
    }

    /// While a store runs it is looked at each second, whatever the engine and the sidecars ask for.
    #[test]
    fn a_running_store_is_looked_at_more_often_than_the_switch() {
        let mut b = Bench::new("wait");
        assert_eq!(b.lifecycle.tick(b.now, &|_| ()), RECHECK);
        b.config("[features]\ntelemetry = true\n");
        b.now += RECHECK;
        assert_eq!(b.lifecycle.tick(b.now, &|_| ()), WHILE_IT_RUNS);
        b.lifecycle.finish();
    }

    /// Its end by force comes in time when it is looked at as often as the tick asks for.
    #[test]
    fn a_store_that_does_not_stop_is_ended_by_force_in_time() {
        let mut b = Bench::new("stuck");
        program(&b.home.join("store"), "echo ready\nexec sleep 60\n");
        b.config("[features]\ntelemetry = true\n");
        b.tick_until(|b| b.said(ON) == 1);
        b.config("");
        b.now += RECHECK;
        let asked = Instant::now();
        let mut wait = b.lifecycle.tick(b.now, &|_| ());
        assert_eq!(wait, WHILE_IT_STOPS);
        while b.runs() {
            std::thread::sleep(wait);
            wait = b.lifecycle.tick(b.now, &|_| ());
        }
        let took = asked.elapsed();
        assert!((2000..2500).contains(&took.as_millis()), "ended after {took:?}");
    }

    /// Its worker, once the store has started.
    fn worker(b: &mut Bench, say: impl Fn(&str) + Send + 'static) -> Worker {
        b.config("[features]\ntelemetry = true\n");
        let lifecycle = std::mem::replace(&mut b.lifecycle, Lifecycle::new(None, None));
        let worker = Worker::start(lifecycle, say).unwrap();
        wait_for(|| b.home.join("store-pid").exists());
        worker
    }

    #[test]
    fn a_supervisor_that_ends_stops_the_store_through_its_worker() {
        let mut b = Bench::new("worker");
        let (heard, said) = channel();
        let worker = worker(&mut b, move |line| heard.send(line.to_string()).unwrap());
        assert_eq!(said.recv_timeout(Duration::from_secs(20)).as_deref(), Ok(ON));
        assert!(!worker.has_ended() && !b.home.join("hung-up").exists());
        worker.finish();
        assert!(b.home.join("hung-up").exists(), "not waited for the store");
    }

    #[test]
    fn a_worker_that_panics_is_noticed_and_lets_the_leash_go() {
        let mut b = Bench::new("panic");
        let worker = worker(&mut b, |line| panic!("a log that fails at: {line}"));
        wait_for(|| worker.has_ended());
        wait_for(|| b.home.join("hung-up").exists());
    }

    /// Puts a stand-in for the exporter in place: it says `ready` and keeps its environment and what
    /// it is given.
    fn stand_in(b: &mut Bench) {
        let home = b.home.display();
        let text = format!(
            "echo $$ > {home}/pid\n/usr/bin/env > {home}/environment\necho ready\nexec /bin/cat > {home}/given\n"
        );
        b.lifecycle.program = Some(program(&b.home.join("exporter"), &text));
    }

    fn wait_for(what: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !what() {
            assert!(Instant::now() < end, "it did not happen in time");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn the_exporter_runs_only_with_both_switches_and_a_collector() {
        const BOTH: &str = "[features]\ntelemetry = true\ntelemetry_export = true\n";
        let mut b = Bench::new("exp");
        stand_in(&mut b);
        let (pid, given) = (b.home.join("pid"), b.home.join("given"));
        let settings = b.home.join("telemetry-export");
        std::fs::create_dir(&settings).unwrap();
        for (config, set) in [
            ("[features]\ntelemetry = true\n", true),
            ("[features]\ntelemetry_export = true\n", true),
            (BOTH, false),
        ] {
            let file = settings.join("settings.json");
            let _ = std::fs::remove_file(&file);
            if set {
                std::fs::write(&file, "{}").unwrap();
            }
            b.config(config);
            b.tick();
            b.tick();
            if config == BOTH {
                b.tick_until(|b| b.said(ON) == 1);
            }
            assert!(b.lifecycle.exporter.is_none() && !pid.exists(), "{config} {set}");
        }

        b.config("");
        b.tick_until(|b| !b.runs());
        std::fs::write(settings.join("settings.json"), "{}").unwrap();
        b.config(BOTH);
        b.tick_until(|_| given.exists());
        let environment = std::fs::read_to_string(b.home.join("environment")).unwrap();
        // The shell adds these two itself.
        let own = ["PWD=", "_=", "SHLVL="];
        for line in environment.lines().filter(|l| !own.iter().any(|o| l.starts_with(o))) {
            let name = line.split('=').next().unwrap();
            assert!(["HOME", "CODEX_HOME", "XDG_RUNTIME_DIR", "XDG_STATE_HOME"].contains(&name)
                || name.starts_with("DREAMFERENCE_"), "{line}");
        }
        // It gets what the store has stored, also what came before it was up.
        b.tick_until(|_| std::fs::read_to_string(&given).unwrap() == format!("{STORED}\n"));
        b.tick_until(|b| b.said("telemetry export: ready") == 1);

        // Switched off: the program is ended in that tick and reaped at a later one, and the store stays.
        let alive = |pid: &str| std::process::Command::new("kill").args(["-0", pid]).stderr(std::process::Stdio::null()).status().unwrap().success();
        let running = std::fs::read_to_string(&pid).unwrap();
        assert!(alive(running.trim()));
        b.config("[features]\ntelemetry = true\n");
        b.tick();
        assert!(b.lifecycle.exporter.is_none() && b.lifecycle.leaving.is_some());
        b.tick_until(|_| !alive(running.trim()));
        assert!(b.runs());
        assert_eq!(b.said.borrow().last().unwrap(), "telemetry export: off");
    }

    /// One that failed, or that found the folder locked by another store, has nothing to send.
    #[test]
    fn the_exporter_runs_only_beside_a_store_of_its_own() {
        let mut b = Bench::new("own");
        stand_in(&mut b);
        let (pid, given) = (b.home.join("pid"), b.home.join("given"));
        std::fs::create_dir(b.home.join("telemetry-export")).unwrap();
        std::fs::write(b.home.join("telemetry-export/settings.json"), "{}").unwrap();
        std::fs::write(b.home.join("broken"), "").unwrap();
        b.config("[features]\ntelemetry = true\ntelemetry_export = true\n");
        b.tick_until(|b| b.starts() == 3);
        assert!(b.lifecycle.exporter.is_none() && !pid.exists());
        assert_eq!(b.said("telemetry export: ready"), 0);

        std::fs::remove_file(b.home.join("broken")).unwrap();
        b.tick_until(|_| given.exists());
        b.tick_until(|b| b.said("telemetry export: ready") == 1);
        std::fs::write(b.home.join("broken"), "").unwrap();
        let store = std::fs::read_to_string(b.home.join("store-pid")).unwrap();
        assert!(std::process::Command::new("kill").args(["-9", store.trim()]).status().unwrap().success());
        b.tick_until(|b| b.starts() == 6);
        assert!(b.lifecycle.exporter.is_none(), "an exporter without a store");
    }

    /// The switch is read every five seconds, and what a store stores before that must reach the exporter.
    #[test]
    fn the_exporter_starts_at_the_tick_in_which_the_store_is_ready() {
        let mut b = Bench::new("soon");
        stand_in(&mut b);
        std::fs::create_dir(b.home.join("telemetry-export")).unwrap();
        std::fs::write(b.home.join("telemetry-export/settings.json"), "{}").unwrap();
        b.config("[features]\ntelemetry = true\ntelemetry_export = true\n");
        let end = Instant::now() + Duration::from_secs(20);
        while !b.lifecycle.served {
            assert!(Instant::now() < end, "the store is not ready in time");
            b.lifecycle.tick(b.now, &|_| ());
        }
        assert!(b.lifecycle.exporter.is_some());
    }

    /// #1562: an exporter that is started again with the value that overrides the air gap would send.
    #[test]
    fn while_the_air_gap_is_not_confirmed_an_exporter_starts_only_to_be_asked() {
        let mut b = Bench::new("unconf");
        stand_in(&mut b);
        let pid = b.home.join("pid");
        let settings = b.home.join("telemetry-export");
        std::fs::create_dir(&settings).unwrap();
        std::fs::write(settings.join("settings.json"), "{}").unwrap();
        // #1692: confirmed while nothing could export. The exporter started now answers that itself.
        std::fs::write(settings.join("air-gap-unanswered"), "").unwrap();
        b.config("[features]\ntelemetry = true\ntelemetry_export = true\n");
        b.tick_until(|_| pid.exists());

        // It reads the air gap as off, and says so before it is started again.
        std::fs::write(settings.join("air-gap-not-confirmed"), "an environment value").unwrap();
        b.tick();
        assert!(b.lifecycle.exporter.is_none());
        std::fs::remove_file(&pid).unwrap();
        b.tick();
        b.tick();
        assert!(b.lifecycle.exporter.is_none() && !pid.exists());

        // The admin sets the air gap on again: somebody has to answer, and leaves after it.
        std::fs::write(settings.join("air-gap-asked"), "1").unwrap();
        b.tick_until(|_| pid.exists());
        std::fs::remove_file(settings.join("air-gap-asked")).unwrap();
        b.tick();
        assert!(b.lifecycle.exporter.is_none());

        std::fs::remove_file(settings.join("air-gap-not-confirmed")).unwrap();
        b.tick_until(|b| b.lifecycle.exporter.is_some());
    }

    #[test]
    fn a_missing_exporter_is_said_once_and_the_store_runs_on() {
        let mut b = Bench::new("noexp");
        b.lifecycle.program = Some(b.home.join("not-there"));
        std::fs::create_dir(b.home.join("telemetry-export")).unwrap();
        std::fs::write(b.home.join("telemetry-export/settings.json"), "{}").unwrap();
        b.config("[features]\ntelemetry = true\ntelemetry_export = true\n");
        b.tick_until(|b| b.said(ON) == 1);
        assert_eq!(b.tick(), 2, "{:?}", b.said.borrow());
        assert!(b.said.borrow()[1].starts_with("telemetry export: not started"));
        assert!(b.runs());
    }

    #[test]
    fn a_store_that_ends_is_said_once_and_tried_again() {
        let mut b = Bench::new("busy");
        std::fs::write(b.home.join("broken"), "").unwrap();
        b.config("[features]\ntelemetry = true\n");
        // A start is counted before the stand-in looks for `broken`: only after its end was that seen.
        b.tick_until(|b| b.starts() == 3 && !b.runs());
        assert_eq!(b.said("it is broken"), 1);
        assert_eq!(b.said("telemetry: the store ended: exit status: 3"), 1);
        std::fs::remove_file(b.home.join("broken")).unwrap();
        b.tick_until(|b| b.said(ON) == 1);
        assert!(b.runs() && b.starts() > 3);
    }

    /// The supervisor ends: the store had its time, and nothing of it is left.
    #[test]
    fn the_store_has_ended_when_finish_returns() {
        let mut b = Bench::new("end");
        let at = b.home.display().to_string();
        // It needs a moment after its leash is closed.
        let text = format!("echo $$ > {at}/store-pid\necho ready\nwhile read -r _; do :; done\nsleep 0.5\n: > {at}/hung-up\n");
        program(&b.home.join("store"), &text);
        b.config("[features]\ntelemetry = true\n");
        b.tick_until(|b| b.said(ON) == 1);
        let pid = std::fs::read_to_string(b.home.join("store-pid")).unwrap();
        b.lifecycle.finish();
        assert!(b.home.join("hung-up").exists(), "not waited for the store");
        // One that has ended and is not reaped still answers this.
        let mut asks = std::process::Command::new("kill");
        let asks = asks.args(["-0", pid.trim()]).stderr(std::process::Stdio::null());
        assert!(!asks.status().unwrap().success(), "the store is not reaped");
    }
}
