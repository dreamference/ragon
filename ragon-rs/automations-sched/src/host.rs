//! The real machine under the scheduler: the benchmark and GPU-window checks of Night Shift's
//! autofill (`night_shift_autofill.py`, `benchmark_night`), the model server's health check and
//! the runs it starts (`ragon automations run-one <run id>`, §4.4).

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use ragon_automations::{AutomationFile, RunRecord, Sidecar};

use crate::engine::Machine;

/// `runner.lock`'s holder names this when a SWE-bench run holds it.
const BENCHMARK_HOLDER: &str = "swe-bench";

/// This machine's name for the sidecar's `node` (§4.3): `RAGON_AUTOMATIONS_NODE`, else the node id
/// file `~/.config/dreamference/node-id`, else `local`.
pub fn machine_name(home: &Path) -> String {
    if let Ok(name) = std::env::var("RAGON_AUTOMATIONS_NODE")
        && !name.trim().is_empty()
    {
        return name.trim().to_string();
    }
    std::fs::read_to_string(home.join(".config/dreamference/node-id")).ok().map(|id| id.trim().to_string()).filter(|id| !id.is_empty()).unwrap_or_else(|| "local".to_string())
}

/// The IANA zone of the machine, `UTC` when it cannot be read.
pub fn local_timezone() -> String {
    iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".to_string())
}

/// Whether `path` is flock-held by another process; `None` when it cannot be told.
#[cfg(unix)]
fn lock_held(path: &Path) -> Option<bool> {
    use std::os::unix::io::AsRawFd;
    let file = std::fs::File::open(path).ok()?;
    // SAFETY: `flock` on a descriptor this function owns; released by closing it.
    let got = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if got == 0 {
        // SAFETY: the same descriptor, unlocking what was just taken.
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
        return Some(false);
    }
    (std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock).then_some(true)
}

#[cfg(not(unix))]
fn lock_held(_path: &Path) -> Option<bool> {
    None
}

/// Why a benchmark or GPU window holds this machine, or `None` (§4.5): the Night Shift runner lock
/// held by a benchmark, `ragon-swe-*` units, or `~/.ragon-gpu.lock` held.
pub fn benchmark_reason(night_dir: &Path, home: &Path) -> Option<String> {
    let runner = night_dir.join("runner.lock");
    if lock_held(&runner) == Some(true) {
        let holder = std::fs::read_to_string(&runner).unwrap_or_default();
        if holder.to_lowercase().contains(BENCHMARK_HOLDER) {
            return Some(holder.trim().to_string());
        }
    }
    if lock_held(&home.join(".ragon-gpu.lock")) == Some(true) {
        return Some("the GPU lock is held".to_string());
    }
    let listed = Command::new("systemctl")
        .args(["--user", "list-units", "--state=active", "--no-legend", "--plain", "ragon-swe-*"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    (!String::from_utf8_lossy(&listed.stdout).trim().is_empty()).then(|| "a ragon-swe-* unit is active".to_string())
}

/// Whether the model server answers `GET /health` (any answer below 500 counts: the model gate
/// answers 401 to a caller without its token and is up).
pub fn model_answers(host: &str, port: u16) -> bool {
    let Some(address) = (host, port).to_socket_addrs().ok().and_then(|mut addresses| addresses.next()) else { return false };
    let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_secs(2)) else { return false };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    if stream.write_all(format!("GET /health HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes()).is_err() {
        return false;
    }
    let mut head = [0u8; 32];
    let Ok(read) = stream.read(&mut head) else { return false };
    let line = String::from_utf8_lossy(&head[..read]);
    line.split_whitespace().nth(1).and_then(|code| code.parse::<u16>().ok()).is_some_and(|code| code < 500)
}

struct Child_ {
    run_id: String,
    automation_id: String,
    night: bool,
    child: Child,
}

/// The machine the scheduler runs on.
pub struct HostMachine {
    home: PathBuf,
    night_dir: PathBuf,
    model_host: String,
    model_port: u16,
    /// The runner: `argv` before the run id, `ragon automations run-one` by default.
    run_one: Vec<String>,
    codex_home: PathBuf,
    children: Vec<Child_>,
}

impl HostMachine {
    pub fn new(home: &Path, codex_home: &Path) -> Self {
        let model_host = std::env::var("DREAMFERENCE_VLLM_HOST").ok().filter(|host| !host.is_empty()).unwrap_or_else(|| "127.0.0.1".to_string());
        let model_port = std::env::var("DREAMFERENCE_VLLM_PORT").ok().and_then(|port| port.parse().ok()).unwrap_or(8000);
        Self {
            home: home.to_path_buf(),
            night_dir: codex_home.join("night"),
            model_host,
            model_port,
            run_one: ["ragon", "automations", "run-one"].iter().map(|part| (*part).to_string()).collect(),
            codex_home: codex_home.to_path_buf(),
            children: Vec::new(),
        }
    }

    /// Replaces the runner's command line (tests, and a build that names `ragon` by path).
    pub fn with_runner(mut self, argv: Vec<String>) -> Self {
        self.run_one = argv;
        self
    }

    fn reap(&mut self) {
        self.children.retain_mut(|entry| matches!(entry.child.try_wait(), Ok(None)));
    }
}

impl Machine for HostMachine {
    fn refresh(&mut self) {
        self.reap();
    }

    fn running(&self, night: bool) -> usize {
        self.children.iter().filter(|entry| entry.night == night).count()
    }

    fn automation_running(&self, automation_id: &str) -> bool {
        self.children.iter().any(|entry| entry.automation_id == automation_id)
    }

    fn benchmark(&self) -> Option<String> {
        benchmark_reason(&self.night_dir, &self.home)
    }

    fn model_up(&self) -> bool {
        model_answers(&self.model_host, self.model_port)
    }

    fn project_problem(&self, file: &AutomationFile) -> Option<String> {
        file.cwds.iter().find(|cwd| !Path::new(cwd).is_dir()).map(|cwd| format!("project not found: {cwd}"))
    }

    fn run_alive(&self, record: &RunRecord) -> bool {
        self.children.iter().any(|entry| entry.run_id == record.run_id)
    }

    fn start(&mut self, file: &AutomationFile, sidecar: &Sidecar, record: &RunRecord) -> Result<(), String> {
        self.reap();
        let (program, args) = self.run_one.split_first().ok_or_else(|| "no runner is configured".to_string())?;
        let child = Command::new(program)
            .args(args)
            .arg(&record.run_id)
            .env("CODEX_HOME", &self.codex_home)
            .env("DREAMFERENCE_VLLM_HOST", &self.model_host)
            .env("RAGON_AUTOMATION_ID", &file.id)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| format!("the runner could not be started: {err}"))?;
        self.children.push(Child_ { run_id: record.run_id.clone(), automation_id: file.id.clone(), night: sidecar.is_night(), child });
        Ok(())
    }
}
