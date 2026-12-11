//! The real machine under the scheduler: the benchmark and GPU-window checks of Night Shift's
//! autofill (`night_shift_autofill.py`, `benchmark_night`), the model server's health check and
//! the runs it starts (`ragon automations run-one <run id>`, §4.4).

use std::ffi::OsString;
use std::sync::Arc;
use std::io::Read as _;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ragon_automations::{AutomationFile, AutomationStore, NightRole, RunRecord, RunState, Sidecar, local_date_iso};

use crate::engine::{Machine, PlaceOutcome, REASON_ALREADY_QUEUED_PREFIX};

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

/// The account's home directory: `HOME`, else `USERPROFILE` (Windows has no `HOME`). Empty values
/// count as unset.
pub fn home_dir() -> Option<PathBuf> {
    home_dir_from(std::env::var_os("HOME"), std::env::var_os("USERPROFILE"))
}

/// [`home_dir`] over given values, so it is testable without touching the environment.
pub fn home_dir_from(home: Option<OsString>, userprofile: Option<OsString>) -> Option<PathBuf> {
    [home, userprofile].into_iter().flatten().find(|value| !value.is_empty()).map(PathBuf::from)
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
    let locks = read_bounded(std::fs::File::open("/proc/locks").ok()?, 1024 * 1024)?;
    Some(locks.lines().any(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        // `1: FLOCK  ADVISORY  WRITE 1234 00:2a:5678 0 EOF`; any lock on the file counts
        fields.iter().any(|field| field.eq_ignore_ascii_case(&key))
    }))
}

/// macOS has no `/proc/locks`: `lsof -t -- <file>` lists the processes that hold the file open
/// (the keeper of a `lockf` or `flock` keeps it open for as long as the lock lives), and opening
/// nothing, it never takes the lock. A missing file or a missing `lsof` is "cannot tell".
#[cfg(target_os = "macos")]
pub fn lock_held(path: &Path) -> Option<bool> {
    std::fs::metadata(path).ok()?;
    probe_lock(Command::new("lsof").args(["-t", "--"]).arg(path))
}

/// Cap the probe pipe while it is being read, including when a child never closes it after overflow.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn probe_lock(command: &mut Command) -> Option<bool> {
    let mut child = command.stdin(Stdio::null()).stderr(Stdio::null()).stdout(Stdio::piped()).spawn().ok()?;
    let output = child.stdout.take().and_then(|pipe| read_bounded(pipe, 64 * 1024));
    if output.is_none() {
        let _ = child.kill();
    }
    let status = child.wait().ok()?;
    lsof_lock_state(status.code(), &output?)
}

/// Windows has no lock probe that does not take the lock (a share-mode open would, for an
/// instant, refuse a real holder): the lock is never read there, and the machine's own holds are a
/// machine row.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn lock_held(_path: &Path) -> Option<bool> {
    None
}

/// What `lsof -t -- <file>` says: a process id on stdout is a holder, exit 1 with nothing is "no
/// process has it open"; any other exit (lsof missing, refused) cannot tell.
pub fn lsof_lock_state(exit_code: Option<i32>, stdout: &str) -> Option<bool> {
    let holders = stdout.lines().any(|line| !line.trim().is_empty() && line.trim().bytes().all(|b| b.is_ascii_digit()));
    match exit_code {
        Some(0) if holders => Some(true),
        Some(1) if stdout.trim().is_empty() => Some(false),
        _ => None,
    }
}

/// The GPU lock files of a machine: `~/.ragon-gpu.lock`, and on a Mac also the older
/// `~/ragon-gpu.lock` that the Mac boxes' bench scripts take with `lockf` (`mac-hold`).
pub fn gpu_lock_files(home: &Path, mac: bool) -> Vec<PathBuf> {
    let mut files = vec![home.join(".ragon-gpu.lock")];
    if mac {
        files.push(home.join("ragon-gpu.lock"));
    }
    files
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn gpu_lock_reason(path: &Path, probe: impl FnOnce(&Path) -> Option<bool>) -> Option<&'static str> {
    match std::fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Ok(_) => match probe(path) {
            Some(true) => Some("the GPU lock is held"),
            Some(false) => None,
            None => Some("the GPU lock state is unknown"),
        },
        Err(_) => Some("the GPU lock state is unknown"),
    }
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
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    for path in gpu_lock_files(home, cfg!(target_os = "macos")) {
        if let Some(reason) = gpu_lock_reason(&path, lock_held) {
            return Some(reason.to_owned());
        }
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
    let Some(url) = model_url(host, port, "/health") else {
        return false;
    };
    reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .and_then(|client| client.get(url).send())
        .is_ok_and(|response| response.status().as_u16() < 500)
}

fn model_url(host: &str, port: u16, path: &str) -> Option<reqwest::Url> {
    let base = if host.contains("://") {
        host.to_string()
    } else if host.parse::<Ipv6Addr>().is_ok() {
        format!("http://[{host}]:{port}")
    } else if host.strip_suffix(']').is_some() || !host.contains(':') {
        format!("http://{host}:{port}")
    } else {
        format!("http://{host}")
    };
    let mut url = reqwest::Url::parse(&base).ok()?;
    url.set_path(path);
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

/// The most sessions the engine may serve at once (AU-3): the `ragon:sessions` gauge of its
/// `/metrics`, the slots it was started with. Whole numbers from 1 to 64 only; anything else (no
/// gauge, a fraction, zero, a figure above the fleet's own ceiling) is "unknown", so the scheduler
/// keeps its fixed cap instead of trusting a number it cannot account for.
pub fn parse_session_total(metrics: &str) -> Option<usize> {
    metrics.lines().find_map(|line| {
        let (name, value) = line.trim().split_once(char::is_whitespace)?;
        if name != "ragon:sessions" {
            return None;
        }
        let total: f64 = value.trim().parse().ok()?;
        (total.fract() == 0.0 && (1.0..=64.0).contains(&total)).then_some(total as usize)
    })
}

/// Reads [`parse_session_total`] from the engine at `host`:`port`. `None` when it does not answer.
pub fn engine_session_total(host: &str, port: u16) -> Option<usize> {
    let url = model_url(host, port, "/metrics")?;
    let response = reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .and_then(|client| client.get(url).send())
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    parse_session_total(&read_bounded(response, MAX_METRICS_BYTES)?)
}

/// The most of a `/metrics` body that is read (the gauge sits in the first lines); a larger body is
/// "unknown", never buffered whole on a machine that shares its RAM with the model.
pub const MAX_METRICS_BYTES: usize = 256 * 1024;

/// Reads at most `limit` bytes of `body` as UTF-8 text, chunked or not (the limit counts the decoded
/// bytes the reader yields). `None` when the body is longer than `limit`, not text, or unreadable.
pub fn read_bounded(body: impl std::io::Read, limit: usize) -> Option<String> {
    let mut bytes = Vec::new();
    body.take((limit as u64).saturating_add(1)).read_to_end(&mut bytes).ok()?;
    if bytes.len() > limit {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// The session pool the scheduler caps its runs by: the operator's own whole positive number
/// (`operator`, the text of `RAGON_AUTOMATIONS_SESSION_POOL`) wins, else the engine's `engine_total`
/// when known and positive. Pure: nothing here reads or writes the process environment.
pub fn resolve_session_pool(operator: Option<&str>, engine_total: Option<usize>) -> Option<usize> {
    operator
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|pool| *pool > 0)
        .or(engine_total.filter(|total| *total > 0))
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
    /// Optional explicit command line for `ragon-admin` (Night Shift window runner).
    night_admin: Option<Vec<OsString>>,
    /// Optional explicit path to `ragon` (Night Shift template queue writer).
    ragon_bin: Option<PathBuf>,
    codex_home: PathBuf,
    /// The engine's session slots, handed in as data (never through the process environment).
    engine_sessions: Option<usize>,
    children: Vec<Child_>,
    /// The primary's placement decision for node-placed runs. Without one such a run is never started here.
    primary: Option<Arc<dyn Primary>>,
}

/// The primary's decision for a node-placed run (AU-1). An implementation that cannot reach the
/// primary, or cannot authenticate its answer, must return [`PlaceOutcome::Unreachable`].
pub trait Primary: Send + Sync {
    fn place(&self, file: &AutomationFile, sidecar: &Sidecar, run_id: &str) -> PlaceOutcome;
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
            night_admin: None,
            ragon_bin: None,
            codex_home: codex_home.to_path_buf(),
            engine_sessions: None,
            children: Vec::new(),
            primary: None,
        }
    }

    /// Gives the machine the engine's session slots; the operator's variable still wins.
    pub fn with_engine_sessions(mut self, total: Option<usize>) -> Self {
        self.engine_sessions = total;
        self
    }

    /// The session pool the run cap is taken from: see [`resolve_session_pool`].
    pub fn session_pool(&self) -> Option<usize> {
        self.session_pool_with(std::env::var("RAGON_AUTOMATIONS_SESSION_POOL").ok().as_deref())
    }

    /// [`Self::session_pool`] with the operator's text passed in (tests need no environment).
    pub fn session_pool_with(&self, operator: Option<&str>) -> Option<usize> {
        resolve_session_pool(operator, self.engine_sessions)
    }

    /// Connects the primary that decides where node-placed runs go.
    #[must_use]
    pub fn with_primary(mut self, primary: Arc<dyn Primary>) -> Self {
        self.primary = Some(primary);
        self
    }

    pub fn for_service(home: &Path, codex_home: &Path, model_host: Option<String>) -> Self {
        let machine = Self::new(home, codex_home).with_model_host(model_host);
        let port = reqwest::Url::parse(&machine.model_host).ok()
            .filter(|url| url.host_str() == Some("localhost") || url.host_str()
                .and_then(|host| host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().ok())
                .is_some_and(|ip| ip.is_loopback()))
            .and_then(|url| url.port()).unwrap_or(machine.model_port);
        let primary = crate::placing::ServicePrimary::new(home, codex_home, machine_name(home), port);
        machine.with_primary(Arc::new(primary))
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

    /// Replaces the `ragon-admin` command line used to run Night Shift windows (tests).
    pub fn with_night_admin(mut self, argv: Vec<OsString>) -> Self {
        self.night_admin = Some(argv);
        self
    }

    /// Replaces the `ragon` executable used to queue repeating Night Shift templates (tests).
    pub fn with_ragon_bin(mut self, path: PathBuf) -> Self {
        self.ragon_bin = Some(path);
        self
    }

    fn resolve_ragon(&self) -> PathBuf {
        let ragon_name = if cfg!(windows) { "ragon.exe" } else { "ragon" };
        if let Some(explicit) = &self.ragon_bin {
            return explicit.clone();
        }
        if let Some(env_bin) = std::env::var_os("RAGON_BIN").filter(|s| !s.is_empty()) {
            return PathBuf::from(env_bin);
        }
        if let Some(first) = self.run_one.first() {
            let sibling = Path::new(first).with_file_name(ragon_name);
            if sibling.is_file() {
                return sibling;
            }
        }
        let local_link = self.home.join(".local/bin").join(ragon_name);
        if local_link.exists() {
            return local_link;
        }
        PathBuf::from(ragon_name)
    }

    fn resolve_night_admin(&self) -> Vec<OsString> {
        if let Some(explicit) = &self.night_admin {
            return explicit.clone();
        }
        let admin_name = if cfg!(windows) { "ragon-admin.exe" } else { "ragon-admin" };
        if let Some(env_bin) = std::env::var_os("RAGON_ADMIN_BIN").filter(|s| !s.is_empty()) {
            return vec![env_bin];
        }
        for candidate in [
            self.home.join(".local/bin").join(admin_name),
            self.home.join(".local/share/dreamference/venv/bin").join(admin_name),
        ] {
            if candidate.exists() {
                return vec![candidate.into_os_string()];
            }
        }
        if let Some(first) = self.run_one.first() {
            let sibling = Path::new(first).with_file_name(admin_name);
            if sibling.is_file() {
                return vec![sibling.into_os_string()];
            }
        }
        vec![OsString::from(admin_name)]
    }

    fn night_env_path(&self, admin_program: &Path) -> OsString {
        let mut entries: Vec<PathBuf> = vec![
            self.home.join(".local/bin"),
            self.home.join(".cargo/bin"),
        ];
        if let Some(parent) = admin_program.parent().filter(|p| !p.as_os_str().is_empty()) {
            entries.push(parent.to_path_buf());
        }
        if let Some(existing) = std::env::var_os("PATH") {
            entries.extend(std::env::split_paths(&existing));
        } else {
            entries.extend([
                PathBuf::from("/usr/local/bin"),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin"),
            ]);
        }
        std::env::join_paths(entries).unwrap_or_else(|_| OsString::from("/usr/local/bin:/usr/bin:/bin"))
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
        let store = AutomationStore::new(&self.codex_home);
        let now = crate::serve::now_ms();
        self.children.retain_mut(|entry| match entry.child.try_wait() {
            Ok(None) => true,
            Ok(Some(status)) => {
                if entry.night
                    && let Ok(mut rec) = store.load_run(&entry.automation_id, &entry.run_id)
                    && matches!(rec.state, RunState::Starting | RunState::Running)
                {
                    rec.ended_at_ms = Some(now);
                    if status.success() {
                        rec.state = RunState::Done;
                        rec.findings = false;
                        rec.archived = true;
                    } else {
                        rec.state = RunState::Failed;
                        rec.findings = true;
                        rec.archived = false;
                        rec.error = Some(format!("night runner exited with {status}"));
                    }
                    let _ = store.save_run(&rec);
                }
                false
            }
            Err(_) => false,
        });
    }

    fn start_night_template(&self, file: &AutomationFile, sidecar: &Sidecar, record: &RunRecord) -> Result<(), String> {
        let Some(repo) = file.cwds.first() else {
            return Err("night template automation has no repository in cwds".to_string());
        };
        let store = AutomationStore::new(&self.codex_home);
        let tz = local_timezone();
        let scheduled_date = local_date_iso(record.scheduled_at_ms, &tz).unwrap_or_default();
        if !scheduled_date.is_empty()
            && let Ok(current) = store.load(&file.id)
            && current.sidecar.last_queued.as_deref() == Some(scheduled_date.as_str())
        {
            let mut skipped = record.clone();
            skipped.state = RunState::Skipped;
            skipped.started_at_ms = None;
            skipped.ended_at_ms = Some(crate::serve::now_ms());
            skipped.archived = true;
            skipped.findings = false;
            skipped.skip_reason = Some(format!("{REASON_ALREADY_QUEUED_PREFIX}{scheduled_date}"));
            let _ = store.save_run(&skipped);
            return Ok(());
        }

        let ragon = self.resolve_ragon();
        let mut cmd = Command::new(&ragon);
        cmd.args(["night", "add"]);
        if let Some(test) = sidecar.test.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            cmd.args(["--test", test]);
        }
        if let Some(best_of) = sidecar.best_of {
            cmd.args(["--best-of", &best_of.to_string()]);
        }
        cmd.arg(&file.prompt)
            .current_dir(repo)
            .env("CODEX_HOME", &self.codex_home)
            .env("HOME", &self.home)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|err| format!("ragon night add could not start: {err}"))?;
        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();
        let out_handle = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stdout_pipe.take() {
                let _ = pipe.read_to_end(&mut buf);
            }
            String::from_utf8_lossy(&buf).into_owned()
        });
        let err_handle = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stderr_pipe.take() {
                let _ = pipe.read_to_end(&mut buf);
            }
            String::from_utf8_lossy(&buf).into_owned()
        });

        let deadline = Instant::now() + Duration::from_secs(60);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("ragon night add timed out".to_string());
                }
                Err(err) => return Err(format!("ragon night add failed: {err}")),
            }
        };
        let stdout = out_handle.join().unwrap_or_default();
        let stderr = err_handle.join().unwrap_or_default();
        let trimmed = stdout.trim_start();
        if !status.success() || !trimmed.starts_with("Queued ") {
            let reason = if !stderr.trim().is_empty() {
                stderr.trim().chars().take(500).collect()
            } else if !trimmed.is_empty() {
                trimmed.trim().chars().take(500).collect()
            } else {
                format!("ragon night add exited with {status}")
            };
            return Err(reason);
        }

        let task_id = trimmed
            .strip_prefix("Queued ")
            .and_then(|rest| rest.split_whitespace().next())
            .map(str::to_string);

        if !scheduled_date.is_empty() {
            let mut updated_sidecar = store.load(&file.id).map(|a| a.sidecar).unwrap_or_else(|_| sidecar.clone());
            updated_sidecar.last_queued = Some(scheduled_date);
            let _ = store.save_sidecar(&file.id, &updated_sidecar);
        }

        let mut done = record.clone();
        done.state = RunState::Done;
        done.ended_at_ms = Some(crate::serve::now_ms());
        done.night_task_id = task_id;
        done.final_message = trimmed.lines().next().map(str::to_string);
        done.findings = false;
        done.archived = true;
        store.save_run(&done).map_err(|err| format!("could not save template run record: {err}"))?;
        Ok(())
    }

    fn start_night_window(&mut self, file: &AutomationFile, sidecar: &Sidecar, record: &RunRecord) -> Result<(), String> {
        let admin_argv = self.resolve_night_admin();
        let (program, base_args) = admin_argv.split_first().ok_or_else(|| "no night runner is configured".to_string())?;
        let mut command = Command::new(program);
        command.args(base_args).args(["night", "run"]);
        if let Some(end) = sidecar.window_end.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            command.args(["--until", end]);
        }
        if self.home.is_dir() {
            command.current_dir(&self.home);
        }
        command
            .env("HOME", &self.home)
            .env("CODEX_HOME", &self.codex_home)
            .env("RAGON_AUTOMATION_ID", &file.id)
            .env("RAGON_AUTOMATION_RUN_ID", &record.run_id)
            .env("RAGON_AUTOMATION_SCHEDULED_MS", record.scheduled_at_ms.to_string())
            .env("DREAMFERENCE_VLLM_HOST", &self.model_host)
            .env("PATH", self.night_env_path(Path::new(program)));
        let ragon = self.resolve_ragon();
        if std::env::var_os("RAGON_NIGHT_RAGON_BIN").is_none() && ragon.is_file() {
            command.env("RAGON_NIGHT_RAGON_BIN", ragon);
        }
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| format!("the night runner could not be started: {err}"))?;
        self.children.push(Child_ {
            run_id: record.run_id.clone(),
            automation_id: file.id.clone(),
            night: true,
            child,
        });
        Ok(())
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

    fn place(&self, file: &AutomationFile, sidecar: &Sidecar, run_id: &str) -> PlaceOutcome {
        match &self.primary {
            Some(primary) => primary.place(file, sidecar, run_id),
            None => PlaceOutcome::Unreachable,
        }
    }

    fn start(&mut self, file: &AutomationFile, sidecar: &Sidecar, record: &RunRecord) -> Result<(), String> {
        self.reap();
        if sidecar.is_night() {
            if sidecar.role == Some(NightRole::Template) {
                return self.start_night_template(file, sidecar, record);
            }
            return self.start_night_window(file, sidecar, record);
        }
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
        self.children.push(Child_ { run_id: record.run_id.clone(), automation_id: file.id.clone(), night: false, child });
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

#[cfg(windows)]
pub fn acquire_instance_lock(path: &Path) -> Option<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::create_dir_all(path.parent()?).ok()?;
    std::fs::OpenOptions::new().create(true).truncate(false).write(true).share_mode(0).open(path).ok()
}

#[cfg(not(any(unix, windows)))]
pub fn acquire_instance_lock(path: &Path) -> Option<std::fs::File> {
    std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(path).ok()
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod lock_tests {
    use super::*;

    #[test]
    fn excessive_probe_output_is_unknown_and_an_existing_unknown_lock_defers_runs() {
        let mut command = Command::new("sh");
        command.args(["-c", "printf '123\n'; printf '%070000d' 0"]);
        assert_eq!(probe_lock(&mut command), None);
        let lock = tempfile::NamedTempFile::new().unwrap();
        assert!(gpu_lock_reason(lock.path(), |_| None).is_some());
        assert!(gpu_lock_reason(lock.path(), |_| Some(false)).is_none());
        let missing = lock.path().with_extension("absent");
        assert!(gpu_lock_reason(&missing, |_| panic!("missing locks need no probe")).is_none());
    }
}
