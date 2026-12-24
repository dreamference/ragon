//! The local telemetry writer's life in the supervisor (specs/DREAMFERENCE_OBSERVABILITY.md O1): it
//! runs while `[features] telemetry = true` stands in the config of the account the supervisor runs
//! as. The file is read again every [`RECHECK`], so the switch needs no restart. The engine never
//! waits for it: a writer that cannot start is one line in the log and is tried again.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ragon_log::telemetry::{self, Writer};

/// How often the switch is read, and a writer that ended is started again.
pub const RECHECK: Duration = Duration::from_secs(5);

/// ragon-serve's flag that names the writer's endpoint. The engines of the Mac and Windows nodes are
/// started without it: their pinned builds do not take it.
const ENGINE_FLAG: &str = "--telemetry";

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
}

impl Lifecycle {
    pub fn new(config: PathBuf, dir: PathBuf) -> Lifecycle {
        Lifecycle {
            place: Some((config, dir)),
            writer: None,
            checked: None,
            failure: None,
            engine_sends: false,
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
            if self.writer.take().is_some() {
                say("telemetry: off");
            }
            self.failure = None;
            return;
        }
        if self.running() {
            return;
        }
        // One whose thread ended still holds its lock and endpoints until it is dropped.
        self.writer = None;
        match Writer::start(true, dir) {
            Ok(writer) => {
                self.writer = writer;
                self.failure = None;
                say("telemetry: on, stored on this machine only");
                if !self.engine_sends {
                    say("telemetry: the engine runs without --telemetry: its requests leave no span");
                }
            }
            Err(e) => {
                if self.failure.as_ref() != Some(&e) {
                    say(&format!("telemetry: not started: {e}"));
                }
                self.failure = Some(e);
            }
        }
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
