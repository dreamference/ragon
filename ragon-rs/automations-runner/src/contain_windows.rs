//! What holds a run's processes on Windows (§4.4 step 3, §4.9): a Job Object with the memory, the
//! number of processes and the share of the processors of the Linux scope. Whatever the app-server
//! starts is in it, the commands of the sandbox's own account too. Windows ends them all when the
//! last handle of the job closes, so also when the runner dies.
//!
//! Windows refuses an allocation past the memory limit and kills nothing; a thread looks once a second
//! whether it did, and at the time, and then ends the run as systemd does.

use std::process::{Child, Command};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use crate::limits::Caps;
use ragon_supervisor::windows_job::{ENGINE_CREATION_FLAGS, JobLimits, LimitedJob};

const SAMPLE: Duration = Duration::from_secs(1);
/// The exit code of what a limit or the end of the run killed.
const ENDED: u32 = 1;

/// The app-server is created suspended and starts once it is in the job; it shows no console.
pub fn prepare(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(ENGINE_CREATION_FLAGS);
}

/// The limits on one app-server and all it starts.
pub struct Contained {
    reason: Arc<Mutex<Option<String>>>,
    stop: Option<Sender<()>>,
    watch: Option<JoinHandle<()>>,
}

impl Contained {
    /// Puts `child`, started as [`prepare`] says, under `caps` and lets it run.
    pub fn hold(child: &Child, caps: Caps) -> std::io::Result<Contained> {
        let max_processes = u32::try_from(caps.processes).unwrap_or(u32::MAX);
        let mut job = LimitedJob::new(JobLimits { memory_bytes: caps.memory_bytes, max_processes })?;
        job.cap_cpu(crate::limits::CPU_PERCENT)?;
        job.adopt_suspended(child)?;
        let reason = Arc::new(Mutex::new(None));
        let (stop, stopped) = mpsc::channel::<()>();
        let (told, began) = (Arc::clone(&reason), Instant::now());
        let watch = std::thread::Builder::new().name("run-limits".into()).spawn(move || {
            while stopped.recv_timeout(SAMPLE) == Err(RecvTimeoutError::Timeout) {
                let over = if job.memory_tripped() {
                    format!("memory limit reached ({} MiB)", caps.memory_bytes >> 20)
                } else if began.elapsed() > caps.lifetime {
                    "time limit reached".to_owned()
                } else {
                    continue;
                };
                *told.lock().unwrap_or_else(PoisonError::into_inner) = Some(over);
                break;
            }
            let _ = job.terminate(ENDED);
        })?;
        Ok(Contained { reason, stop: Some(stop), watch: Some(watch) })
    }

    /// The limit that ended the run, if one did.
    pub fn reason(&self) -> Option<String> {
        self.reason.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Ends everything the run started and still runs.
    pub fn end(&mut self) {
        drop(self.stop.take());
        if let Some(watch) = self.watch.take() {
            let _ = watch.join();
        }
    }
}

impl Drop for Contained {
    fn drop(&mut self) {
        self.end();
    }
}
