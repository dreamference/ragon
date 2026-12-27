//! A place for a run among the primary's agent runs (specs/DREAMFERENCE_FRONTDOOR.md R49).
//!
//! Cloud tasks, Night Shift and automations share one cap and one queue, which `ragon-admin` keeps.
//! Its helper `node agent-run --start=<run id>` says `wait`, or holds the queue and says `start`: the
//! scheduler starts its runner and answers `started`, so that no other run takes the place between.
//! The id stays inside one argument: a process whose last argument is the id counts as the runner.

use std::ffi::OsString;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ragon_safegit::programs::Started;

/// How long the helper may take: another starter may hold the queue while it starts its run.
const ANSWER_WITHIN: Duration = Duration::from_secs(30);
/// How long the helper may take to write the place down and end.
const END_WITHIN: Duration = Duration::from_secs(10);

/// The queue's answer for one run.
#[derive(Debug, PartialEq, Eq)]
pub enum Place {
    /// The run may start now. [`crate::engine::Machine::start`] must follow at once.
    Start,
    /// The run waits for its turn.
    Wait,
    /// The queue could not be asked, so the run waits too; the reason is for its record.
    Unknown(String),
}

/// The helper that holds the queue for the run that starts now.
pub(crate) struct Held {
    child: Started,
    answer: Option<ChildStdin>,
}

impl Held {
    /// Says that the run's process exists, and waits until its place is written down.
    pub(crate) fn started(mut self) {
        if let Some(answer) = self.answer.as_mut() {
            let _ = answer.write_all(b"started\n");
        }
    }
}

impl Drop for Held {
    /// Without `started`, the closed pipe tells the helper that nothing was started.
    fn drop(&mut self) {
        self.answer = None;
        end(&mut self.child);
    }
}

/// Asks for a place; the second value holds it until the run has started.
pub(crate) fn ask(admin: &[OsString], home: &Path, path: &OsString, run_id: &str) -> (Place, Option<Held>) {
    let mut child = match helper(admin, home, path, &format!("--start={run_id}")) {
        Ok(child) => child,
        Err(reason) => return (Place::Unknown(reason), None),
    };
    let answer = child.stdin.take();
    let (send, said) = mpsc::channel();
    if let Some(output) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut line = String::new();
            let _ = BufReader::new(output).read_line(&mut line);
            let _ = send.send(line);
        });
    }
    let word = said.recv_timeout(ANSWER_WITHIN).unwrap_or_default();
    let mut held = Held { child, answer };
    match word.trim() {
        "start" => (Place::Start, Some(held)),
        "wait" => (Place::Wait, None),
        _ => {
            let _ = held.child.kill();
            (Place::Unknown("ragon-admin did not say whether an agent run may start".to_string()), None)
        }
    }
}

/// Takes a run that will not start out of the queue.
pub(crate) fn leave(admin: &[OsString], home: &Path, path: &OsString, run_id: &str) {
    if let Ok(mut child) = helper(admin, home, path, &format!("--leave={run_id}")) {
        end(&mut child);
    }
}

fn helper(admin: &[OsString], home: &Path, path: &OsString, asked: &str) -> Result<Started, String> {
    let (program, base) = admin.split_first().ok_or_else(|| "no ragon-admin is configured".to_string())?;
    let mut command = ragon_safegit::programs::given_with(program, Some(path)).map_err(|error| error.to_string())?;
    command.args(base).args(["node", "agent-run", asked]).env("HOME", home).env("PATH", path);
    if home.is_dir() {
        command.current_dir(home);
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("ragon-admin could not be asked for a place: {err}"))
}

fn end(child: &mut Child) {
    let until = Instant::now() + END_WITHIN;
    while Instant::now() < until {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = child.kill();
    let _ = child.wait();
}
