//! The local telemetry writer's life in the supervisor (specs/DREAMFERENCE_OBSERVABILITY.md O1): it
//! runs while `[features] telemetry = true` stands in the config of the account the supervisor runs
//! as. The file is read again every [`RECHECK`], so the switch needs no restart. The engine never
//! waits for it: a writer that cannot start is one line in the log and is tried again.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ragon_log::telemetry::{self, Writer};

use crate::telemetry_export::{self, Exporter};

/// How often the switch is read, and a writer that ended is started again.
pub const RECHECK: Duration = Duration::from_secs(5);

/// ragon-serve's flag that names the writer's endpoint. The engines of the Mac and Windows nodes are
/// started without it: their pinned builds do not take it.
const ENGINE_FLAG: &str = "--telemetry";

/// Names the `config.toml` of a Windows node's service, whose state folder is `state_dir`: the one in the
/// web home beside it, which the `web` sidecar is started with (`--node-home {data_dir}`) and which Admin
/// therefore reads. The service's own profile holds none.
pub fn use_node_config(state_dir: &std::path::Path) {
    let data_root = state_dir.parent().unwrap_or(state_dir);
    telemetry::use_home(data_root.join("web").join(".ragon"));
}

/// Whether the switch is on now, in the config of the account this process runs as.
pub fn on() -> bool {
    telemetry::default_config().is_some_and(|config| telemetry::enabled_in(&config))
}

/// The writer, or its absence, as the supervision loop holds it.
pub struct Lifecycle {
    /// The config file and the writer's directory; `None` for an account without a home.
    place: Option<(PathBuf, PathBuf)>,
    writer: Option<Writer>,
    checked: Option<Instant>,
    /// The last failure said, so that it is said once.
    failure: Option<String>,
    /// Whether the engine was started with [`ENGINE_FLAG`]: one started without it sends no span.
    engine_sends: bool,
    /// The program that exports, beside this one; run only while `telemetry_export` is on too.
    program: Option<PathBuf>,
    exporter: Option<Exporter>,
    /// The last line said about the export, so that a restart does not say it again.
    export_said: Option<String>,
}

impl Lifecycle {
    pub fn new(config: PathBuf, dir: PathBuf) -> Lifecycle {
        Lifecycle {
            place: Some((config, dir)),
            writer: None,
            checked: None,
            failure: None,
            engine_sends: false,
            program: telemetry_export::beside_this_program(),
            exporter: None,
            export_said: None,
        }
    }

    /// For the config and the diagnostics directory of the account this process runs as.
    /// `engine`: the engine's command line.
    pub fn of_the_user(engine: &[String]) -> Lifecycle {
        let mut lifecycle = Lifecycle::new(PathBuf::new(), PathBuf::new());
        lifecycle.engine_sends = engine.iter().any(|arg| arg == ENGINE_FLAG);
        lifecycle.place = telemetry::default_config().zip(telemetry::default_dir());
        lifecycle
    }

    pub fn running(&self) -> bool {
        self.writer.as_ref().is_some_and(Writer::running)
    }

    /// Follows the switch, at most once per [`RECHECK`].
    pub fn tick(&mut self, now: Instant, say: &dyn Fn(&str)) {
        if self
            .checked
            .is_some_and(|at| now.duration_since(at) < RECHECK)
        {
            return;
        }
        self.checked = Some(now);
        let Some((config, dir)) = &self.place else {
            return;
        };
        if !telemetry::enabled_in(config) {
            self.exporter = None;
            if self.writer.take().is_some() {
                say("telemetry: off");
            }
            self.failure = None;
            return;
        }
        if self.running() {
            self.export(say);
            return;
        }
        self.exporter = None;
        // One whose thread ended still holds its lock and endpoints until it is dropped.
        self.writer = None;
        match Writer::start(true, dir) {
            Ok(writer) => {
                self.writer = writer;
                self.failure = None;
                say("telemetry: on, stored on this machine");
                if !self.engine_sends {
                    say("telemetry: the engine runs without --telemetry: its requests leave no span");
                }
                self.export(say);
            }
            Err(e) => {
                if self.failure.as_ref() != Some(&e) {
                    say(&format!("telemetry: not started: {e}"));
                }
                self.failure = Some(e);
            }
        }
    }

    /// Follows the export's switch while the writer runs. With it off, or without a collector, there
    /// is no process.
    fn export(&mut self, say: &dyn Fn(&str)) {
        let mut tell = |said: &mut Option<String>, line: String| {
            if said.as_ref() != Some(&line) {
                say(&format!("telemetry export: {line}"));
                *said = Some(line);
            }
        };
        if let Some(exporter) = &mut self.exporter {
            exporter.says().for_each(|line| tell(&mut self.export_said, line));
        }
        let (Some((config, dir)), Some(writer), Some(program)) =
            (&self.place, &self.writer, &self.program)
        else {
            return;
        };
        if !telemetry::export_enabled_in(config) || !telemetry_export::collector_is_set(dir) {
            if self.exporter.take().is_some() {
                tell(&mut self.export_said, "off".into());
            }
            return;
        }
        if telemetry_export::waits_for_the_admin(dir) {
            self.exporter = None;
            tell(&mut self.export_said, "held: the air gap is not confirmed".into());
            return;
        }
        if self.exporter.as_mut().is_some_and(Exporter::running) {
            return;
        }
        self.exporter = match Exporter::start(program, writer) {
            Ok(exporter) => Some(exporter),
            Err(e) => {
                tell(&mut self.export_said, format!("not started: {e}"));
                None
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A lifecycle in a folder of its own, the lines it said, and its clock.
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
            let mut lifecycle = Lifecycle::new(home.join("config.toml"), home.join("telemetry"));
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
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.home);
        }
    }

    #[test]
    fn with_the_switch_off_or_absent_nothing_is_made() {
        let mut b = Bench::new("off");
        assert_eq!(b.tick(), 0);
        b.config("[features]\ntelemetry = false\n");
        assert_eq!(b.tick(), 0);
        assert!(!b.lifecycle.running() && !b.home.join("telemetry").exists());
    }

    #[test]
    fn the_writer_follows_the_switch_without_a_restart() {
        let mut b = Bench::new("on");
        b.config("[features]\ntelemetry = true\n");
        assert_eq!(b.tick(), 1);
        assert!(b.lifecycle.running());
        assert_eq!(b.tick(), 1, "a running writer is left alone");
        #[cfg(unix)]
        assert!(b.home.join("telemetry/launcher.sock").exists());

        b.config("[features]\ntelemetry = false\n");
        assert_eq!(b.tick(), 2);
        assert!(!b.lifecycle.running());
        assert!(!b.home.join("telemetry/launcher.sock").exists());

        b.config("[features]\ntelemetry = true\n");
        assert_eq!(b.tick(), 3);
        assert!(b.lifecycle.running());
    }

    /// Puts a stand-in for the exporter in place: it says `ready` and keeps its environment and what
    /// it is given.
    #[cfg(unix)]
    fn stand_in(b: &mut Bench) {
        use std::os::unix::fs::PermissionsExt;
        let program = b.home.join("exporter");
        let home = b.home.display();
        let script = format!(
            "#!/bin/sh\necho $$ > {home}/pid\n/usr/bin/env > {home}/environment\necho ready\nexec /bin/cat > {home}/given\n"
        );
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        b.lifecycle.program = Some(program);
    }

    #[cfg(unix)]
    fn wait_for(what: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !what() {
            assert!(Instant::now() < end, "it did not happen in time");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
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
            assert!(b.lifecycle.exporter.is_none() && !pid.exists(), "{config} {set}");
        }

        std::fs::write(settings.join("settings.json"), "{}").unwrap();
        b.tick();
        wait_for(|| given.exists());
        let environment = std::fs::read_to_string(b.home.join("environment")).unwrap();
        // The shell adds these two itself.
        let own = ["PWD=", "_=", "SHLVL="];
        for line in environment.lines().filter(|l| !own.iter().any(|o| l.starts_with(o))) {
            let name = line.split('=').next().unwrap();
            assert!(["HOME", "CODEX_HOME", "XDG_RUNTIME_DIR", "XDG_STATE_HOME"].contains(&name)
                || name.starts_with("DREAMFERENCE_"), "{line}");
        }
        let producer = telemetry::Producer::start(true, "web", &b.home.join("telemetry")).unwrap();
        let turn = telemetry::Operation::registered("web", "web.turn").unwrap();
        producer.emit(&telemetry::Record::event(turn, telemetry::Severity::Info, 7));
        wait_for(|| std::fs::read_to_string(&given).unwrap().contains("\"ts\":7"));
        b.tick();
        assert!(b.said.borrow().contains(&"telemetry export: ready".to_string()));

        // Switched off: the program is gone when the tick returns, and the writer stays.
        let alive = |pid: &str| std::process::Command::new("kill").args(["-0", pid]).stderr(std::process::Stdio::null()).status().unwrap().success();
        let running = std::fs::read_to_string(&pid).unwrap();
        assert!(alive(running.trim()));
        b.config("[features]\ntelemetry = true\n");
        b.tick();
        assert!(!alive(running.trim()) && b.lifecycle.running());
        assert_eq!(b.said.borrow().last().unwrap(), "telemetry export: off");
    }

    /// #1562: an exporter that is started again with the value that overrides the air gap would send.
    #[cfg(unix)]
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
        b.tick();
        wait_for(|| pid.exists());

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
        b.tick();
        wait_for(|| pid.exists());
        std::fs::remove_file(settings.join("air-gap-asked")).unwrap();
        b.tick();
        assert!(b.lifecycle.exporter.is_none());

        std::fs::remove_file(settings.join("air-gap-not-confirmed")).unwrap();
        b.tick();
        assert!(b.lifecycle.exporter.is_some());
    }

    #[test]
    fn a_missing_exporter_is_said_once_and_the_writer_runs_on() {
        let mut b = Bench::new("noexp");
        b.lifecycle.program = Some(b.home.join("not-there"));
        std::fs::create_dir(b.home.join("telemetry-export")).unwrap();
        std::fs::write(b.home.join("telemetry-export/settings.json"), "{}").unwrap();
        b.config("[features]\ntelemetry = true\ntelemetry_export = true\n");
        assert_eq!((b.tick(), b.tick()), (2, 2));
        assert!(b.said.borrow()[1].starts_with("telemetry export: not started"));
        assert!(b.lifecycle.running());
    }

    #[test]
    fn a_writer_that_cannot_start_is_said_once_and_tried_again() {
        let mut b = Bench::new("busy");
        b.config("[features]\ntelemetry = true\n");
        let other = Writer::start(true, &b.home.join("telemetry")).unwrap();
        assert_eq!((b.tick(), b.tick()), (1, 1));
        assert!(b.said.borrow()[0].contains("another writer runs"));
        drop(other);
        assert_eq!(b.tick(), 2);
        assert!(b.lifecycle.running());
    }
}
