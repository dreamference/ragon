//! What the two owners do with their [`Child`]: it runs while the switch is on. There is never more than one,
//! and only [`Keeper::finish`] waits for it. Each owner has a thread of its own for this, never its main loop:
//! the log, the switch's file and the start of a process can all be held.

use crate::{Child, State};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How long a store that was asked to stop may take.
const GRACE: Duration = Duration::from_secs(2);
/// How soon the owner calls again while [`Keeper::stops`], so that the end by force comes in time.
pub const WHILE_IT_STOPS: Duration = Duration::from_millis(100);
/// The pause before a store that ended by itself is started again. It doubles each time, up to the longest
/// one; a store that ran for so long begins again with the first.
const RETRY: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(60);
/// Different lines that are remembered, so that each is said once.
const SAID_MAX: usize = 16;

pub struct Keeper {
    program: PathBuf,
    dir: PathBuf,
    /// Also one that ended by itself, until the next one starts: its last faults may still come.
    child: Option<Child>,
    /// When it was asked to stop.
    stopped: Option<Instant>,
    ready: Option<Instant>,
    /// Set while nothing runs because the last one failed: when the next one starts.
    again: Option<Instant>,
    retry: Duration,
    said: Vec<String>,
}

impl Keeper {
    /// `program` is the one whose hidden subcommand is the store, and `dir` the store's folder.
    pub fn new(program: PathBuf, dir: PathBuf) -> Keeper {
        Keeper {
            program,
            dir,
            child: None,
            stopped: None,
            ready: None,
            again: None,
            retry: RETRY,
            said: Vec::new(),
        }
    }

    /// Follows the switch as it is `now`. To be called about once a second, also while it stays as it is, and
    /// every [`WHILE_IT_STOPS`] while a store stops: one that does not stop in time is ended here.
    pub fn tick(&mut self, on: bool, now: Instant, say: &dyn Fn(&str)) {
        if !on {
            self.stop(now);
        }
        if let Some(child) = &mut self.child {
            let state = child.poll();
            // A log that is held must not hold the end by force: its last faults are said after its end.
            if state != State::Stopping {
                let faults = child.take_faults();
                faults.into_iter().for_each(|fault| self.tell(fault, say));
            }
            match (state, self.stopped) {
                (State::Ended(_), Some(_)) => {
                    self.child = None;
                    self.stopped = None;
                    say("telemetry: off");
                }
                (State::Ended(status), None) if self.again.is_none() => {
                    if self
                        .ready
                        .is_some_and(|at| now.duration_since(at) >= RETRY_MAX)
                    {
                        self.retry = RETRY;
                        self.said.clear();
                    }
                    self.failed(now, format!("telemetry: the store ended: {status}"), say);
                }
                (State::Ready, _) if self.ready.is_none() => {
                    self.ready = Some(now);
                    self.tell("telemetry: on, stored on this machine".to_owned(), say);
                }
                (State::Stopping, Some(at)) if now.duration_since(at) >= 2 * GRACE => {
                    let line = "telemetry: the store does not end; no other one starts before";
                    self.tell(line.to_owned(), say);
                }
                _ => {}
            }
        }
        let due = match self.again {
            Some(at) => now >= at,
            None => self.child.is_none(),
        };
        if on && due {
            self.start(now, say);
        }
    }

    /// Asks for the end of what runs, and of what would be started again.
    pub fn stop(&mut self, now: Instant) {
        if self.again.take().is_some() {
            self.child = None;
        }
        self.retry = RETRY;
        if let Some(child) = &mut self.child
            && self.stopped.is_none()
        {
            child.stop(GRACE);
            self.stopped = Some(now);
            self.said.clear();
        }
    }

    fn start(&mut self, now: Instant, say: &dyn Fn(&str)) {
        self.child = None;
        self.again = None;
        self.ready = None;
        match Child::spawn(&self.program, &self.dir) {
            Ok(child) => self.child = Some(child),
            Err(e) => self.failed(now, format!("telemetry: not started: {e}"), say),
        }
    }

    fn failed(&mut self, now: Instant, why: String, say: &dyn Fn(&str)) {
        self.tell(why, say);
        self.again = Some(now + self.retry);
        self.retry = RETRY_MAX.min(2 * self.retry);
    }

    fn tell(&mut self, line: String, say: &dyn Fn(&str)) {
        if self.said.contains(&line) {
            return;
        }
        say(&line);
        if self.said.len() == SAID_MAX {
            self.said.remove(0);
        }
        self.said.push(line);
    }

    /// Whether there is a store that has not ended.
    pub fn runs(&self) -> bool {
        self.child.is_some() && self.again.is_none()
    }

    /// Whether a store that was asked to stop has not ended. Until then no other one starts, so the switch need
    /// not be read, and nothing that may be held belongs between two ticks.
    pub fn stops(&self) -> bool {
        self.stopped.is_some()
    }

    /// Whether that store is ready and was not asked to stop.
    pub fn serves(&self) -> bool {
        self.runs() && self.ready.is_some() && self.stopped.is_none()
    }

    /// What was stored since the last call, as OTLP lines; see [`Child::take_lines`].
    pub fn take_lines(&mut self) -> Vec<String> {
        self.child.as_mut().map_or_else(Vec::new, Child::take_lines)
    }

    /// For an owner that ends: stops the store and waits for it, no longer than its time to stop.
    pub fn finish(&mut self) {
        let Some(child) = &mut self.child else {
            return;
        };
        child.stop(GRACE);
        let end = Instant::now() + GRACE + Duration::from_millis(500);
        while !matches!(child.poll(), State::Ended(_)) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
