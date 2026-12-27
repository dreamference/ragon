//! The local telemetry writer of a Linux node (specs/DREAMFERENCE_OBSERVABILITY.md O1). A Mac or a Windows
//! node runs it in its supervisor; a Linux node has none, and this monitor is its service that always
//! runs. It only stores: nothing here starts an exporter.
//!
//! The monitor's main thread only reads the switch: it also feeds the service manager's watchdog, which
//! kills it after 60 s of silence, and a slow disk can hold the start and the end of a writer longer.

use ragon_log::telemetry::{self, Period, Writer};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long the monitor's own end waits for the writer. Its last records take it half a second at
/// most; a store that takes longer is left behind.
const END: Duration = Duration::from_secs(2);

/// The writer, running exactly while `[features] telemetry` is on.
pub struct TelemetryWriter {
    /// The config file and the writer's directory; `None` for an account without a home.
    place: Option<(PathBuf, PathBuf)>,
    /// There is never a second one: a new one waits until the last has ended.
    keeper: Option<Keeper>,
    /// Said that no thread could be made, so that it is said once.
    refused: bool,
}

/// The period of the switch as last read; `None` while it is off. Locked for no step that can wait.
type Current = Arc<Mutex<Option<Arc<Period>>>>;

/// The thread that starts the writer, tries again and ends it.
struct Keeper {
    current: Current,
    thread: JoinHandle<()>,
}

impl TelemetryWriter {
    /// For the config and the diagnostics directory of the account this process runs as.
    pub fn of_the_user() -> TelemetryWriter {
        TelemetryWriter {
            place: telemetry::default_config().zip(telemetry::default_dir()),
            keeper: None,
            refused: false,
        }
    }

    /// Reads the switch and has it followed, without waiting for the store. A writer that cannot start,
    /// or ended, is tried again at the next call.
    pub fn follow_switch(&mut self) {
        let Some((config, dir)) = &self.place else {
            return;
        };
        let on = telemetry::enabled_in(config);
        if let Some(ended) = self.keeper.take_if(|k| k.thread.is_finished()) {
            let _ = ended.thread.join();
        }
        if let Some(keeper) = &self.keeper {
            keeper.tell(on);
        } else if on {
            match Keeper::start(dir.clone()) {
                Ok(keeper) => {
                    self.keeper = Some(keeper);
                    self.refused = false;
                }
                Err(e) => {
                    if !self.refused {
                        eprintln!("telemetry: not started: {e}");
                    }
                    self.refused = true;
                }
            }
        }
    }
}

impl Drop for TelemetryWriter {
    fn drop(&mut self) {
        let Some(keeper) = &self.keeper else {
            return;
        };
        keeper.tell(false);
        let start = Instant::now();
        while !keeper.thread.is_finished() && start.elapsed() < END {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Keeper {
    fn start(dir: PathBuf) -> std::io::Result<Keeper> {
        let current = Current::new(Mutex::new(Some(Arc::default())));
        let theirs = current.clone();
        let thread = std::thread::Builder::new()
            .name("telemetry".into())
            .spawn(move || keep(&theirs, &dir))?;
        Ok(Keeper { current, thread })
    }

    /// A switch-off ends the period here and now, whatever the disk holds, and a switch-on begins
    /// another: the thread may see neither before both are over.
    fn tell(&self, on: bool) {
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        if !on {
            if let Some(period) = current.take() {
                period.end();
            }
        } else if current.is_none() {
            *current = Some(Arc::default());
        }
        drop(current);
        self.thread.thread().unpark();
    }
}

/// Keeps a writer running in each period until the switch is off; looks each time it is told of the switch.
fn keep(current: &Mutex<Option<Arc<Period>>>, dir: &Path) {
    // The last failure said, so that it is said once.
    let mut failure = None;
    let now = || {
        current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    };
    while let Some(period) = now() {
        let mut writer: Option<Writer> = None;
        while period.lasts() {
            if !writer.as_ref().is_some_and(Writer::running) {
                // One whose thread ended still holds its lock and endpoints until it is dropped.
                drop(writer.take());
                match Writer::start_in(&period, dir) {
                    Ok(started) => {
                        if started.is_some() {
                            eprintln!("telemetry: on, stored on this machine");
                        }
                        writer = started;
                        failure = None;
                    }
                    Err(e) => {
                        if failure.as_ref() != Some(&e) {
                            eprintln!("telemetry: not started: {e}");
                        }
                        failure = Some(e);
                    }
                }
            }
            // Told of the end meanwhile: it does not wait then.
            std::thread::park();
        }
        if writer.take().is_some() {
            eprintln!("telemetry: off");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;

    #[test]
    fn the_monitors_end_does_not_wait_for_a_store_that_hangs() {
        let home = tempfile::tempdir_in("/tmp").unwrap();
        let (config, dir) = (home.path().join("config.toml"), home.path().join("t"));
        std::fs::write(&config, "[features]\ntelemetry = true\n").unwrap();
        std::fs::create_dir(&dir).unwrap();
        // A named pipe: the writer's start waits in it for the other end, held below.
        let counters = dir.join("counters.json");
        let name = std::ffi::CString::new(counters.as_os_str().as_bytes()).unwrap();
        // SAFETY: a NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let mut telemetry = TelemetryWriter {
            place: Some((config, dir)),
            keeper: None,
            refused: false,
        };
        telemetry.follow_switch();
        let start = Instant::now();
        let held = loop {
            let end = std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&counters);
            if let Ok(end) = end {
                break end;
            }
            assert!(start.elapsed() < Duration::from_secs(30), "no writer came");
            std::thread::sleep(Duration::from_millis(10));
        };

        let (done, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(telemetry);
            let _ = done.send(());
        });
        // The limit only ends a failed test.
        let ended = ended.recv_timeout(Duration::from_secs(30));
        assert!(ended.is_ok(), "the end waits for the store");
        std::fs::remove_file(&counters).unwrap();
        drop(held);
    }
}
