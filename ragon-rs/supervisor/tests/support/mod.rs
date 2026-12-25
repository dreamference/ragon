//! What the drills share.

use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

/// A supervisor a drill started. Dropped while it still runs (a failed drill), it is asked to stop,
/// which also stops its engine and sidecars; one that does not answer is killed, its engine and the
/// sidecars that left a pid file with it.
pub struct Supervisor {
    child: Child,
    state: PathBuf,
    /// The folder whose `<id>/pid` files name sidecars. Only a drill's own folder: never the
    /// temporary folder itself.
    pub sidecar_root: Option<PathBuf>,
}

impl Supervisor {
    pub fn spawn(command: &mut Command, state: &Path) -> Self {
        Self { child: command.spawn().unwrap(), state: state.to_path_buf(), sidecar_root: None }
    }
}

impl Deref for Supervisor {
    type Target = Child;

    fn deref(&self) -> &Child {
        &self.child
    }
}

impl DerefMut for Supervisor {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        let until = Instant::now() + Duration::from_secs(15);
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < until {
            // Written again each time: a supervisor that is still starting removes an earlier one.
            let _ = std::fs::write(self.state.join("stop"), b"stop\n");
            std::thread::sleep(Duration::from_millis(100));
        }
        if !matches!(self.child.try_wait(), Ok(None)) {
            return;
        }
        let status = std::fs::read_to_string(self.state.join("status.txt")).unwrap_or_default();
        for (key, pid) in ragon_supervisor::core::parse_status(&status) {
            if key == "engine_pid" && pid.parse::<u32>().is_ok() {
                kill(&pid);
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        // After the supervisor, so that none of them is started again.
        let Some(entries) = self.sidecar_root.as_ref().and_then(|root| std::fs::read_dir(root).ok()) else { return };
        for entry in entries.flatten() {
            if let Ok(pid) = std::fs::read_to_string(entry.path().join("pid"))
                && pid.trim().parse::<u32>().is_ok()
            {
                kill(pid.trim());
            }
        }
    }
}

fn kill(pid: &str) {
    let (program, args): (_, &[&str]) = if cfg!(windows) { ("taskkill", &["/F", "/PID"]) } else { ("kill", &["-9"]) };
    let _ = Command::new(program).args(args).arg(pid).output();
}
