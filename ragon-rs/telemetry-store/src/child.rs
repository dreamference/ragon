//! The owner's side: starts the store, watches it and stops it. No method waits for the child or for a
//! disk, so the watchdog's thread can call them, and none needs an async runtime.

use crate::{COMMAND, READY};
use std::io::{self, BufRead, BufReader, PipeReader};
use std::path::Path;
use std::process::{self, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How much may wait for [`Child::take_lines`]: as much as waits in the store itself.
const LINES_MAX_BYTES: usize = 1024 * 1024;
/// How much may wait for [`Child::take_faults`].
const FAULTS_MAX_BYTES: usize = 32 * 1024;

/// Where the child is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Started, and has not said [`crate::READY`].
    Starting,
    Ready,
    /// Asked to stop, or ended by force, and not yet reaped.
    Stopping,
    /// Reaped: only now may another one be started.
    Ended(ExitStatus),
}

/// One store process. Dropping it ends the leash, so the store stops by itself.
pub struct Child {
    process: process::Child,
    /// Its standard input, on which nothing is ever written.
    leash: Option<ChildStdin>,
    /// Since it was asked to stop: when it is ended by force.
    kill_at: Option<Instant>,
    heard: Arc<Mutex<Heard>>,
}

/// What it said that nobody took yet.
#[derive(Default)]
struct Heard {
    ready: bool,
    lines: Waiting,
    faults: Waiting,
}

#[derive(Default)]
struct Waiting {
    lines: Vec<String>,
    bytes: usize,
}

impl Waiting {
    fn keep(&mut self, line: String, max_bytes: usize) {
        if self.bytes + line.len() <= max_bytes {
            self.bytes += line.len();
            self.lines.push(line);
        }
    }

    fn take(&mut self) -> Vec<String> {
        std::mem::take(self).lines
    }
}

impl Child {
    /// Starts `program telemetry-store --dir DIR` and returns at once.
    pub fn spawn(program: &Path, dir: &Path) -> io::Result<Child> {
        let heard = Arc::<Mutex<Heard>>::default();
        // The readers first: without one of them there is no process that nobody owns.
        let (out, to_out) = io::pipe()?;
        listen(out, &heard, |heard, line| {
            if line == READY {
                heard.ready = true;
            } else {
                heard.lines.keep(line, LINES_MAX_BYTES);
            }
        })?;
        let (faults, to_faults) = io::pipe()?;
        listen(faults, &heard, |heard, line| {
            heard.faults.keep(line, FAULTS_MAX_BYTES);
        })?;
        let mut command = Command::new(program);
        command
            .arg(COMMAND)
            .arg("--dir")
            .arg(dir)
            .stdin(Stdio::piped())
            .stdout(to_out)
            .stderr(to_faults);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let mut process = command.spawn()?;
        Ok(Child {
            leash: process.stdin.take(),
            process,
            kill_at: None,
            heard,
        })
    }

    /// Looks, and reaps a child that has ended. One that has had its grace is ended by force here.
    pub fn poll(&mut self) -> State {
        self.force();
        match self.process.try_wait() {
            Ok(Some(status)) => State::Ended(status),
            _ if self.kill_at.is_some() => State::Stopping,
            _ if self.heard().ready => State::Ready,
            _ => State::Starting,
        }
    }

    /// Asks a ready child to stop and gives it `grace`; one that is still starting is ended at once.
    /// Returns at once: go on with [`Child::poll`] until [`State::Ended`].
    pub fn stop(&mut self, grace: Duration) {
        if self.kill_at.is_none() {
            let grace = if self.heard().ready {
                grace
            } else {
                Duration::ZERO
            };
            self.kill_at = Some(Instant::now() + grace);
        }
        self.force();
        self.leash = None;
    }

    /// What the store has stored since the last call, as OTLP lines. What does not fit in a bounded room
    /// until then is dropped.
    pub fn take_lines(&mut self) -> Vec<String> {
        self.heard().lines.take()
    }

    /// The faults that the store has told of since the last call, bounded in the same way. The last ones
    /// may come after [`State::Ended`].
    pub fn take_faults(&mut self) -> Vec<String> {
        self.heard().faults.take()
    }

    fn force(&mut self) {
        if self.kill_at.is_some_and(|at| at <= Instant::now()) {
            // Does nothing to a child that was reaped. An error leaves it to the next look.
            let _ = self.process.kill();
        }
    }

    fn heard(&self) -> MutexGuard<'_, Heard> {
        lock(&self.heard)
    }
}

fn lock(heard: &Mutex<Heard>) -> MutexGuard<'_, Heard> {
    heard.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reads a standard stream of the child on a thread of its own, to the end.
fn listen(
    from: PipeReader,
    heard: &Arc<Mutex<Heard>>,
    hear: impl Fn(&mut Heard, String) + Send + 'static,
) -> io::Result<()> {
    let heard = heard.clone();
    std::thread::Builder::new()
        .name("telemetry-store".into())
        .spawn(move || {
            for line in BufReader::new(from).lines().map_while(Result::ok) {
                hear(&mut lock(&heard), line);
            }
        })
        .map(drop)
}
