//! The real machine under the scheduler: the benchmark and GPU-window checks of Night Shift's
//! autofill (`night_shift_autofill.py`, `benchmark_night`), the model server's health check and
//! the runs it starts (`ragon automations run-one <run id>`, §4.4).

use std::ffi::OsString;
use std::io::Read as _;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ragon_automations::{AutomationFile, AutomationStore, NightRole, RunRecord, RunState, Sidecar, local_date_iso};

use crate::engine::{Machine, REASON_ALREADY_QUEUED_PREFIX};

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
    probe_response(host, port, "/health", HEALTH_BODY_MAX).is_some_and(|(status, _)| status < 500)
}

/// Largest `/health` body read for the session pool; a longer body counts as unknown.
pub const HEALTH_BODY_MAX: u64 = 4096;

/// Largest session count taken from a node's configuration; a larger value is ignored (unknown).
pub const SESSION_POOL_MAX: usize = 4096;

/// The session pool the node launched its engine with (`DREAMFERENCE_MODEL_SESSIONS`), or `None`
/// when unset, not a positive integer or above `SESSION_POOL_MAX`.
pub fn configured_session_pool() -> Option<usize> {
    let value = std::env::var("DREAMFERENCE_MODEL_SESSIONS").ok()?;
    parse_pool(value.trim())
}

fn parse_pool(text: &str) -> Option<usize> {
    text.parse::<usize>().ok().filter(|pool| (1..=SESSION_POOL_MAX).contains(pool))
}

const METRICS_BODY_MAX: u64 = 256 * 1024;

enum HealthPool {
    Reported(usize),
    ReadMetrics,
}

fn health_pool(body: &[u8]) -> Option<HealthPool> {
    if body.len() as u64 > HEALTH_BODY_MAX { return None }
    let text = std::str::from_utf8(body).ok()?.trim();
    if text.eq_ignore_ascii_case("ok") { return Some(HealthPool::ReadMetrics) }
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    if let Some(status) = value.as_str() {
        return status.eq_ignore_ascii_case("ok").then_some(HealthPool::ReadMetrics);
    }
    let object = value.as_object()?;
    if let Some(status) = object.get("status")
        && !status.as_str()?.eq_ignore_ascii_case("ok")
    {
        return None;
    }
    match object.get("session_pool") {
        Some(count) => parse_pool(&count.as_u64()?.to_string()).map(HealthPool::Reported),
        None if object.contains_key("status") => Some(HealthPool::ReadMetrics),
        None => None,
    }
}

fn metrics_pool(body: &[u8]) -> Option<usize> {
    let mut pool = None;
    for line in std::str::from_utf8(body).ok()?.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("ragon:sessions") else { continue };
        if !rest.starts_with('{') && !rest.starts_with(char::is_whitespace) { continue }
        let (series, sample) = line.rsplit_once(char::is_whitespace)?;
        if series != "ragon:sessions" && !(series.starts_with("ragon:sessions{") && series.ends_with('}')) { return None }
        let (whole, fraction) = sample.split_once('.').unwrap_or((sample, ""));
        if pool.is_some() || !whole.bytes().all(|b| b.is_ascii_digit()) || !fraction.bytes().all(|b| b == b'0') { return None }
        pool = Some(parse_pool(whole)?);
    }
    pool
}

/// The live engine reports its allocated resident slots in the ragon:sessions gauge.
/// A configured limit can restrict admission, but cannot supply an unobserved capacity.
pub fn model_session_pool(host: &str, port: u16, configured: Option<usize>) -> Option<usize> {
    let (status, body) = probe_response(host, port, "/health", HEALTH_BODY_MAX)?;
    if !(200..300).contains(&status) { return None }
    let count = match health_pool(&body)? {
        HealthPool::Reported(pool) => pool,
        HealthPool::ReadMetrics => {
            let (status, metrics) = probe_response(host, port, "/metrics", METRICS_BODY_MAX)?;
            if !(200..300).contains(&status) { return None }
            metrics_pool(&metrics)?
        }
    };
    (count <= configured.unwrap_or(SESSION_POOL_MAX)).then_some(count)
}

fn probe_response(host: &str, port: u16, route: &str, limit: u64) -> Option<(u16, Vec<u8>)> {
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
    url.set_path(route);
    url.set_query(None);
    url.set_fragment(None);

    let response = reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .and_then(|client| client.get(url).send())
        .ok()?;
    let status = response.status().as_u16();
    let mut body = Vec::new();
    response.take(limit + 1).read_to_end(&mut body).ok()?;
    if body.len() as u64 > limit { return None }
    Some((status, body))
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
    /// Sessions the node's engine was launched with; `/health` only says `ok`.
    session_pool: Option<usize>,
    /// The runner executable beside Ragon, or explicit argv for a synthetic machine.
    run_one: Vec<OsString>,
    /// Optional explicit command line for `ragon-admin` (Night Shift window runner).
    night_admin: Option<Vec<OsString>>,
    /// Optional explicit path to `ragon` (Night Shift template queue writer).
    ragon_bin: Option<PathBuf>,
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
            session_pool: configured_session_pool(),
            run_one,
            night_admin: None,
            ragon_bin: None,
            codex_home: codex_home.to_path_buf(),
            children: Vec::new(),
        }
    }

    /// Sets the session pool the engine was launched with (tests, and a caller that knows it).
    pub fn with_session_pool(mut self, pool: Option<usize>) -> Self {
        self.session_pool = pool;
        self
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

    fn session_pool(&self) -> Option<usize> {
        model_session_pool(&self.model_host, self.model_port, self.session_pool)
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

#[cfg(not(unix))]
pub fn acquire_instance_lock(path: &Path) -> Option<std::fs::File> {
    std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(path).ok()
}

#[cfg(test)]
mod capacity_tests {
    use super::*;
    #[test]
    fn ambiguous_or_out_of_range_capacity_is_unknown() {
        for report in [
            "ragon:sessions 0", "ragon:sessions 4097", "ragon:sessions 2.5",
            "ragon:sessions NaN", "ragon:sessions_resident 4", "ragon:sessions 4\nragon:sessions 6",
        ] {
            assert_eq!(metrics_pool(report.as_bytes()), None);
        }
        assert!(health_pool(br#"{"status":"down","session_pool":4}"#).is_none());
        assert!(health_pool(br#"{"session_pool":4097}"#).is_none());
    }
}
