//! A Linux monitor owns one writer process. Ending its lifetime also ends a startup stuck
//! in a filesystem call. Reaping and unlinking finish before another writer can be started.

use ragon_log::telemetry::{self, Writer};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;

pub const COMMAND: &str = "telemetry-writer";

/// A byte on stdout means all endpoints are live. EOF on stdin requests an orderly drain.
pub fn worker() -> Result<(), String> {
    let (config, dir) = telemetry::default_config()
        .zip(telemetry::default_dir())
        .ok_or("missing telemetry home")?;
    let Some(writer) = Writer::start(telemetry::enabled_in(&config), &dir)? else {
        return Ok(());
    };
    eprintln!("telemetry: on, stored on this machine");
    io::stdout().write_all(b"1").map_err(|e| e.to_string())?;
    io::stdout().flush().map_err(|e| e.to_string())?;
    let mut input = [0];
    while writer.running() {
        if readable(&io::stdin(), 1000).map_err(|e| e.to_string())? {
            io::stdin().read(&mut input).map_err(|e| e.to_string())?;
            break;
        }
    }
    drop(writer);
    Ok(())
}

fn readable(pipe: &impl AsRawFd, millis: i32) -> io::Result<bool> {
    let mut fd = libc::pollfd {
        fd: pipe.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: fd is one initialized pollfd and the pipe lives throughout the wait.
    match unsafe { libc::poll(&mut fd, 1, millis) } {
        -1 => Err(io::Error::last_os_error()),
        n => Ok(n > 0),
    }
}

fn start() -> io::Result<Child> {
    let parent = std::process::id();
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg(COMMAND)
        .env_remove("NOTIFY_SOCKET")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    // SAFETY: only async-signal-safe syscalls between fork and exec. Checking the parent
    // after prctl closes the race with a monitor that died before the signal was armed.
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() as u32 != parent {
                libc::_exit(1);
            }
            Ok(())
        });
    }
    cmd.spawn()
}

/// The sampler does no writer filesystem work. Its watchdog has a 60-second deadline.
#[derive(Default)]
pub struct Owner {
    child: Option<Child>,
    retiring: Option<JoinHandle<io::Result<()>>>,
}

impl Owner {
    pub fn tick(&mut self) {
        if let Err(e) = self.update() {
            eprintln!("telemetry: not started: {e}");
        }
    }

    fn update(&mut self) -> io::Result<()> {
        if self.retiring.as_ref().is_some_and(|t| !t.is_finished()) {
            return Ok(());
        }
        if let Some(thread) = self.retiring.take() {
            thread
                .join()
                .map_err(|_| io::Error::other("writer cleanup panicked"))??;
        }
        let Some((config, dir)) = telemetry::default_config().zip(telemetry::default_dir()) else {
            return Ok(());
        };
        let enabled = telemetry::enabled_in(&config);
        if let Some(child) = self.child.as_mut() {
            if !enabled || child.try_wait()?.is_some() {
                self.stop(dir);
            }
        } else if enabled {
            self.child = Some(start()?);
        }
        Ok(())
    }

    fn stop(&mut self, dir: PathBuf) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        let stdout = child.stdout.as_mut().expect("piped at spawn");
        let ready = readable(stdout, 0).unwrap_or(false) && stdout.read_exact(&mut [0]).is_ok();
        drop(child.stdin.take());
        // A start has nothing to drain. Give a running writer a short opportunity to flush
        // records already queued. A stalled store must not consume the watchdog deadline.
        if !ready || !readable(stdout, 150).unwrap_or(false) {
            let _ = child.kill();
        }
        self.retiring = Some(std::thread::spawn(move || {
            child.wait()?;
            Writer::reap_endpoints(&dir)
        }));
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        if let Some(dir) = telemetry::default_dir() {
            self.stop(dir);
        }
        if let Some(thread) = self.retiring.take() {
            let _ = thread.join();
        }
    }
}
