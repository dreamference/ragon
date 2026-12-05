//! The real machine under the scheduler: the benchmark and GPU-window checks of Night Shift's
//! autofill (`night_shift_autofill.py`, `benchmark_night`), the model server's health check and
//! the runs it starts (`ragon automations run-one <run id>`, §4.4).

use std::ffi::OsString;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use ragon_automations::{AutomationFile, RunRecord, Sidecar};

use crate::engine::Machine;

/// `runner.lock`'s holder names this when a SWE-bench run holds it.
const BENCHMARK_HOLDER: &str = "swe-bench";

/// Executable name installed beside Ragon, outside PATH.
pub const RUNNER_NAME: &str = if cfg!(windows) {
    "ragon-automation-run-one.exe"
} else {
    "ragon-automation-run-one"
};

/// Resolves the runner beside the actual launcher, including when the launcher is a symlink.
pub fn runner_beside_launcher(ragon: &Path) -> PathBuf {
    ragon.canonicalize().unwrap_or_else(|_| ragon.to_path_buf()).with_file_name(RUNNER_NAME)
}

/// Whether this user can execute the sibling runner. Do not start it as part of the check.
pub fn runner_is_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: path is a NUL-terminated C string valid for the duration of the call.
        unsafe { libc::faccessat(libc::AT_FDCWD, path.as_ptr(), libc::X_OK, libc::AT_EACCESS) == 0 }
    }
    #[cfg(not(target_os = "linux"))]
    true
}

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

/// Whether another process holds a lock on `path`, read from `/proc/locks` so that probing never
/// takes the lock (a probe that did would make a real holder's `flock -n` fail for that instant).
/// `None` when it cannot be told (not Linux, no such file).
#[cfg(target_os = "linux")]
pub fn lock_held(path: &Path) -> Option<bool> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).ok()?;
    let (dev, inode) = (meta.dev(), meta.ino());
    let key = format!("{:02x}:{:02x}:{inode}", libc::major(dev), libc::minor(dev));
    let locks = std::fs::read_to_string("/proc/locks").ok()?;
    Some(locks.lines().any(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        // `1: FLOCK  ADVISORY  WRITE 1234 00:2a:5678 0 EOF`; any lock on the file counts
        fields.iter().any(|field| field.eq_ignore_ascii_case(&key))
    }))
}

#[cfg(not(target_os = "linux"))]
pub fn lock_held(_path: &Path) -> Option<bool> {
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
    let mut cmd = Command::new("systemctl");
    cmd.args(["--user", "list-units", "--state=active", "--no-legend", "--plain", "ragon-swe-*"])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    if std::env::var_os("HOME").is_some_and(|real_home| Path::new(&real_home) != home) {
        cmd.env("HOME", home)
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("DBUS_SESSION_BUS_ADDRESS");
    }
    let listed = cmd.output().ok()?;
    (!String::from_utf8_lossy(&listed.stdout).trim().is_empty()).then(|| "a ragon-swe-* unit is active".to_string())
}

/// Whether the model server answers `GET /health` (any answer below 500 counts: the model gate
/// answers 401 to a caller without its token and is up).
pub fn model_answers(host: &str, port: u16) -> bool {
    let base = if host.contains("://") {
        host.to_string()
    } else if host.parse::<Ipv6Addr>().is_ok() {
        format!("http://[{host}]:{port}")
    } else if host.strip_suffix(']').is_some() || !host.contains(':') {
        format!("http://{host}:{port}")
    } else {
        format!("http://{host}")
    };
    let Ok(mut url) = reqwest::Url::parse(&base) else {
        return false;
    };
    url.set_path("/health");
    url.set_query(None);
    url.set_fragment(None);

    reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .and_then(|client| client.get(url).send())
        .is_ok_and(|response| response.status().as_u16() < 500)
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
    /// The runner executable beside Ragon, or explicit argv for a synthetic machine.
    run_one: Vec<OsString>,
    codex_home: PathBuf,
    children: Vec<Child_>,
}

impl HostMachine {
    pub fn new(home: &Path, codex_home: &Path) -> Self {
        let model_port = std::env::var("DREAMFERENCE_VLLM_PORT").ok().and_then(|port| port.parse().ok()).unwrap_or(8000);
        let run_one = std::env::current_exe().ok().map(|exe| runner_beside_launcher(&exe).into_os_string()).into_iter().collect();
        Self {
            home: home.to_path_buf(),
            night_dir: codex_home.join("night"),
            model_host: std::env::var("DREAMFERENCE_VLLM_HOST").ok().filter(|host| !host.is_empty())
                .unwrap_or_else(|| format!("http://{}:{model_port}", Ipv4Addr::LOCALHOST)),
            model_port,
            run_one,
            codex_home: codex_home.to_path_buf(),
            children: Vec::new(),
        }
    }

    /// Uses the same configured model endpoint as the caller's app-server.
    pub fn with_model_host(mut self, host: Option<String>) -> Self {
        if let Some(host) = host {
            self.model_host = host;
        }
        self
    }

    /// Replaces the runner's command line (tests, and a build that names `ragon` by path).
    pub fn with_runner(mut self, argv: Vec<OsString>) -> Self {
        self.run_one = argv;
        self
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn require_executable_runner(&self) -> std::io::Result<()> {
        match self.run_one.first() {
            Some(program) if runner_is_executable(Path::new(program)) => Ok(()),
            Some(program) => Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("automation runner is not executable: {program:?}"),
            )),
            None => Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no automation runner is configured",
            )),
        }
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
        let mut command = Command::new(program);
        command.args(args).arg(&record.run_id)
            .env("CODEX_HOME", &self.codex_home)
            .env("RAGON_AUTOMATION_ID", &file.id)
            .env("DREAMFERENCE_VLLM_HOST", &self.model_host);
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| format!("the runner could not be started: {err}"))?;
        self.children.push(Child_ { run_id: record.run_id.clone(), automation_id: file.id.clone(), night: sidecar.is_night(), child });
        Ok(())
    }
}

/// Takes the scheduler's `.scheduler.lock`, independently of the store's writer lock. Only one loop fires the
/// automations of a store, so a `ragon-automations-serve` beside `ragon web` waits as a standby.
/// The lock is held as long as the returned file lives. `None` when another process holds it.
#[cfg(unix)]
pub fn acquire_instance_lock(path: &Path) -> Option<std::fs::File> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    use std::os::unix::io::AsRawFd;
    if let Some(parent) = path.parent() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(parent).ok()?;
    }
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(path).ok()?;
    // SAFETY: `flock` on a descriptor this function owns; the lock is released when it is closed.
    (unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0).then_some(file)
}

#[cfg(not(unix))]
pub fn acquire_instance_lock(path: &Path) -> Option<std::fs::File> {
    std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(path).ok()
}
