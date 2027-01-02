//! The real machine under the scheduler: the benchmark and GPU-window checks of Night Shift's
//! autofill (`night_shift_autofill.py`, `benchmark_night`), the model server's health check and
//! the runs it starts (`ragon automations run-one <run id>`, §4.4).

use std::ffi::{OsStr, OsString};
use std::fs::OpenOptions;
use std::io::{Read as _, Seek as _, Write as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, ToSocketAddrs as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use ragon_automations::{
    AutomationError, AutomationFile, AutomationKind, AutomationStore, NO_IDENTITY, NightRole, RunRecord, RunState, Sidecar,
    local_date_iso, make_run_id, next_due_time, resolve_anchor_ms,
};
use ragon_node_locator::{self as locator, Node};
use serde_json::{Value, json};

use crate::engine::{Machine, REASON_ALREADY_QUEUED_PREFIX, REASON_MODEL_DOWN, REASON_NO_LIVE_APP_SERVER, SessionPool};
use crate::place::{self, Held, Place};
use crate::vpn;

/// `runner.lock`'s holder names this when a SWE-bench run holds it.
const BENCHMARK_HOLDER: &str = "swe-bench";

const ADMIN_NAME: &str = if cfg!(windows) { "ragon-admin.exe" } else { "ragon-admin" };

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

/// Whether `codex_home` is the user's own home, `~/.ragon`. A path through a link names the folder it
/// leads to; a folder that is not there yet is compared by the one that would hold it.
pub fn is_owner_home(codex_home: &Path, home: &Path) -> bool {
    let real = |path: &Path| {
        path.canonicalize().ok().or_else(|| Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?)))
    };
    let own = home.join(".ragon");
    codex_home == own || real(codex_home).is_some_and(|path| Some(path) == real(&own))
}

/// Whether this user can execute a program; on Windows, whether it is a file. It is not started.
pub fn runner_is_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: path is a NUL-terminated C string valid for the duration of the call.
        unsafe { libc::faccessat(libc::AT_FDCWD, path.as_ptr(), libc::X_OK, libc::AT_EACCESS) == 0 }
    }
    #[cfg(not(unix))]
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
    node_identity(home).unwrap_or_else(|| NO_IDENTITY.to_string())
}

/// The machine's own node identity, which lasts. A name from `RAGON_AUTOMATIONS_NODE` may be there for
/// one start only.
pub(crate) fn node_identity(home: &Path) -> Option<String> {
    std::fs::read_to_string(home.join(".config/dreamference/node-id")).ok().map(|id| id.trim().to_string()).filter(|id| !id.is_empty())
}

/// What the store keeps of the take-over in `.first-identity`.
#[derive(serde::Serialize, serde::Deserialize)]
struct FirstIdentity {
    /// The identity that took the entries of [`NO_IDENTITY`] over.
    identity: String,
    /// Entries of that time whose owner could not be read yet; only these are looked at again.
    unread: Vec<String>,
}

impl FirstIdentity {
    fn path(store: &AutomationStore) -> PathBuf {
        store.sidecars_root().join(".first-identity")
    }

    /// `None` when no identity took the entries over yet.
    fn load(store: &AutomationStore) -> ragon_automations::Result<Option<Self>> {
        match std::fs::read_to_string(Self::path(store)) {
            Ok(text) => serde_json::from_str(&text).map(Some).map_err(|err| AutomationError::Json(err.to_string())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    fn save(&self, store: &AutomationStore) -> ragon_automations::Result<()> {
        let text = serde_json::to_string(self).map_err(|err| AutomationError::Json(err.to_string()))?;
        std::fs::create_dir_all(store.sidecars_root())?;
        let path = Self::path(store);
        let tmp = path.with_extension("tmp");
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        Ok(std::fs::rename(&tmp, &path)?)
    }
}

/// An automation made while the machine had no node identity belongs to this machine: its first
/// `identity` takes those entries over, once. An entry of another node is never taken, and nothing is
/// while the scheduler runs under another name (`machine`). The caller holds the scheduler's instance
/// lock: a loop that still runs without an identity keeps its entries.
///
/// # Errors
/// An entry could not be read or written, or the note that it is done; the next start tries again.
pub(crate) fn take_over_local(store: &AutomationStore, machine: &str, identity: Option<&str>) -> ragon_automations::Result<()> {
    if identity != Some(machine) || machine == NO_IDENTITY {
        return Ok(());
    }
    let only = match FirstIdentity::load(store)? {
        Some(first) if first.identity != machine || first.unread.is_empty() => return Ok(()),
        Some(first) => Some(first.unread),
        None => None,
    };
    let unread = store.replace_owner(NO_IDENTITY, machine, only.as_deref())?;
    let first = FirstIdentity { identity: machine.to_string(), unread };
    first.save(store)?;
    if first.unread.is_empty() {
        return Ok(());
    }
    Err(AutomationError::Validation(format!("the settings of {} cannot be read; the next start tries again", first.unread.join(", "))))
}

/// Whether the machine named in a run record is this one. A record from before the first identity
/// keeps the name of that time.
pub(crate) fn is_our_name(store: &AutomationStore, machine: &str, name: &str) -> bool {
    name == machine || (name == NO_IDENTITY && matches!(FirstIdentity::load(store), Ok(Some(first)) if first.identity == machine))
}

/// Why a node of `primary` starts no automation and takes no new one. The id is empty when it is not
/// known which primary that is.
pub fn node_refusal(primary: &str) -> String {
    let primary = if primary.is_empty() { String::new() } else { format!(" {primary},") };
    format!("an automation cannot run on a node: nodes only compute the model, and automations run on the primary,{primary} or on your own computer; create it there")
}

/// The id of the primary this machine is a node of: what the account of `home` knows of it
/// (`primary` in its `node-advertise.json`), else what the installed node's service says, which keeps
/// the pin of a Mac or Windows node in a home of its own (tracker #2003). Empty when the machine is a
/// node and it cannot be told of whom. None on a user's own computer, on the primary, and when the
/// file cannot be read and no service is installed.
pub fn primary_of_node(home: &Path) -> Option<String> {
    let named = std::fs::read(home.join(".config/dreamference/node-advertise.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|role| role["primary"].as_str().map(|primary| primary.trim().to_string()))
        .filter(|primary| !primary.is_empty());
    named.or_else(|| locator::service_says().flatten())
}

/// The IANA zone of the machine, `UTC` when it cannot be read.
pub fn local_timezone() -> String {
    iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".to_string())
}

/// The account's home directory: `HOME`; on Windows `USERPROFILE`, else `HOME`. Empty values
/// count as unset.
pub fn home_dir() -> Option<PathBuf> {
    let (home, profile) = (std::env::var_os("HOME"), std::env::var_os("USERPROFILE"));
    if cfg!(windows) {
        home_dir_from(profile, home)
    } else {
        home_dir_from(home, profile)
    }
}

/// The first of two values that is set and not empty, so the rule is testable without touching
/// the environment.
pub fn home_dir_from(first: Option<OsString>, second: Option<OsString>) -> Option<PathBuf> {
    [first, second].into_iter().flatten().find(|value| !value.is_empty()).map(PathBuf::from)
}

/// How many times `/proc/locks` is read before a lock counts as not held. The kernel hands the
/// list out a page at a time; a lock taken or dropped elsewhere between two pages shifts it, so an
/// entry at a page boundary can be missing from one read (a held lock was missed in 271 of 20,000
/// reads while five processes took and dropped locks). A lock is held if any read shows it; all of
/// them missing it at once was never seen.
#[cfg(target_os = "linux")]
const PROC_LOCKS_READS: usize = 5;

/// Whether another process holds a lock on `path`, read from `/proc/locks` so that probing never
/// takes the lock (a probe that did would make a real holder's `flock -n` fail for that instant).
/// A read that misses the lock is repeated (see `PROC_LOCKS_READS`) before it counts as not held.
/// `None` when it cannot be told (not Linux, no such file, `/proc/locks` unreadable).
#[cfg(target_os = "linux")]
pub fn lock_held(path: &Path) -> Option<bool> {
    lock_held_with(path, |path| std::fs::read_to_string(path).ok())
}

#[cfg(target_os = "linux")]
fn lock_held_with(path: &Path, read: impl Fn(&str) -> Option<String>) -> Option<bool> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    let mounted_identity = || {
        // O_PATH does not open the file for I/O or interfere with a lock held by this process.
        let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_PATH)
            .open(path).ok()?;
        let inode = file.metadata().ok()?.ino();
        let info = read(&format!("/proc/self/fdinfo/{}", file.as_raw_fd()))?;
        let id = info.lines().find_map(|line| line.strip_prefix("mnt_id:"))?.trim();
        let mounts = read("/proc/self/mountinfo")?;
        let device = mounts.lines().find_map(|line| {
            let mut fields = line.split_whitespace();
            (fields.next()? == id).then(|| fields.nth(1))?
        })?;
        let (major, minor) = device.split_once(':')?;
        Some((major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?, inode))
    };
    // stat answers with the subvolume device on btrfs; procfs uses the mount's device.
    let (major, minor, inode) = mounted_identity().or_else(|| {
        let meta = std::fs::metadata(path).ok()?;
        Some((libc::major(meta.dev()), libc::minor(meta.dev()), meta.ino()))
    })?;
    let key = format!("{major:02x}:{minor:02x}:{inode}");
    lock_held_in(&key, || read("/proc/locks"))
}

/// `lock_held` with the reader passed in: up to `PROC_LOCKS_READS` reads, stopping at the first that
/// lists `key`; `None` as soon as a read fails.
#[cfg(target_os = "linux")]
fn lock_held_in(key: &str, mut read: impl FnMut() -> Option<String>) -> Option<bool> {
    for _ in 0..PROC_LOCKS_READS {
        let locks = read()?;
        let listed = locks.lines().any(|line| {
            // `1: FLOCK  ADVISORY  WRITE 1234 00:2a:5678 0 EOF`; any lock on the file counts
            line.split_whitespace().any(|field| field.eq_ignore_ascii_case(key))
        });
        if listed {
            return Some(true);
        }
    }
    Some(false)
}

#[cfg(not(target_os = "linux"))]
pub fn lock_held(_path: &Path) -> Option<bool> {
    None
}

/// The lock probe of `automations_wave2`: `lock_held`, and on a Mac `lsof -t -- <file>`, which lists
/// the processes that hold the file open and, opening nothing, never takes the lock. A missing file
/// or a missing `lsof` is "cannot tell".
fn probe_gpu_lock(path: &Path) -> Option<bool> {
    #[cfg(target_os = "macos")]
    {
        std::fs::metadata(path).ok()?;
        probe_lock(ragon_safegit::programs::start("lsof").into_program().ok()?.args(["-t", "--"]).arg(path))
    }
    #[cfg(not(target_os = "macos"))]
    {
        lock_held(path)
    }
}

/// Cap the probe pipe while it is being read, including when a child never closes it after overflow.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn probe_lock(command: &mut std::process::Command) -> Option<bool> {
    let mut child = command.stdin(Stdio::null()).stderr(Stdio::null()).stdout(Stdio::piped()).spawn().ok()?;
    let output = child.stdout.take().and_then(|pipe| read_bounded(pipe, 64 * 1024));
    if output.is_none() {
        let _ = child.kill();
    }
    let status = child.wait().ok()?;
    lsof_lock_state(status.code(), &output?)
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
/// held by a benchmark, `ragon-swe-*` units, or `~/.ragon-gpu.lock` held. With `wave2`
/// (`[features] automations_wave2`) a Mac probes the locks too, also watches `~/ragon-gpu.lock`, and
/// a GPU lock file whose state cannot be told holds the machine.
pub fn benchmark_reason(night_dir: &Path, home: &Path, wave2: bool) -> Option<String> {
    let probe: fn(&Path) -> Option<bool> = if wave2 { probe_gpu_lock } else { lock_held };
    let runner = night_dir.join("runner.lock");
    if probe(&runner) == Some(true) {
        let holder = std::fs::read_to_string(&runner).unwrap_or_default();
        if holder.to_lowercase().contains(BENCHMARK_HOLDER) {
            return Some(holder.trim().to_string());
        }
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if wave2 {
        for path in gpu_lock_files(home, cfg!(target_os = "macos")) {
            if let Some(reason) = gpu_lock_reason(&path, probe) {
                return Some(reason.to_owned());
            }
        }
    }
    if !wave2 && lock_held(&home.join(".ragon-gpu.lock")) == Some(true) {
        return Some("the GPU lock is held".to_string());
    }
    #[cfg(target_os = "linux")]
    {
        // Another home's units are not this user's service manager's to list (tests, a second user).
        let own_home = std::env::var_os("HOME").is_none_or(|real| Path::new(&real) == home);
        own_home.then(|| swe_unit_reason(Path::new("systemctl"), user_manager_dir().as_deref())).flatten()
    }
    #[cfg(not(target_os = "linux"))]
    None
}

/// What holds the machine when nothing can tell whether a benchmark runs.
pub const REASON_CANNOT_TELL: &str = "cannot tell whether a benchmark runs";

/// The runtime directory of this user's service manager, or `None` where none runs (a container, a
/// system without systemd): no benchmark unit can run there.
#[cfg(target_os = "linux")]
fn user_manager_dir() -> Option<PathBuf> {
    let set = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    // SAFETY: getuid has no precondition and cannot fail.
    let usual = PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() }));
    set.into_iter().chain([usual]).find(|dir| dir.join("systemd/private").exists())
}

/// Whether a `ragon-swe-*` unit is active, asked of `systemctl` when a user service manager runs in
/// `runtime_dir`. No clear answer holds the machine: starting beside a benchmark spoils it.
#[cfg(target_os = "linux")]
pub fn swe_unit_reason(systemctl: &Path, runtime_dir: Option<&Path>) -> Option<String> {
    let runtime_dir = runtime_dir?;
    let Ok(mut cmd) = ragon_safegit::programs::given(systemctl) else { return Some(REASON_CANNOT_TELL.to_string()) };
    cmd.args(["--user", "list-units", "--state=active", "--no-legend", "--plain", "ragon-swe-*"]).env("XDG_RUNTIME_DIR", runtime_dir);
    match cmd.into_program().and_then(|cmd| ragon_safegit::run(cmd, Duration::from_secs(5))) {
        Ok(listed) if listed.status.success() => {
            (!String::from_utf8_lossy(&listed.stdout).trim().is_empty()).then(|| "a ragon-swe-* unit is active".to_string())
        }
        _ => Some(REASON_CANNOT_TELL.to_string()),
    }
}

/// What the scheduler itself asks a model server or a node. It sends them nothing else: every other
/// request is one of a run, whose `ragon` first proves who is there.
#[derive(Clone, Copy, Debug)]
enum Question {
    /// Who it is, and which primary it follows.
    Who,
    /// Whether its model server is up.
    Health,
    /// How many resident model sessions its engine has allocated.
    Metrics,
}

/// Where `question` is asked of the machine at the base address `host`, in this order. `None` when it may
/// not be asked: at a name on the overlay, the overlay name of one of the nodes `known` here, or an address that
/// is `in_vpn`, nothing is asked before `ragon` has proved who is there. Below the path of the address, as a
/// proxy may serve a machine there. Nowhere for what is no http or https address.
///
/// Nobody asked has proved who it is, so none is sent the user info of the address, and [`asker`] verifies no
/// certificate: a node's own is trusted under its pin alone, which `ragon` has. An answer opens nothing.
fn asked_at(question: Question, host: &str, known: &[Option<&Node>], in_vpn: impl FnOnce(&reqwest::Url) -> bool) -> Option<Vec<String>> {
    let Ok(mut url) = reqwest::Url::parse(host.trim()) else { return Some(Vec::new()) };
    let name = url.host_str().unwrap_or_default();
    if known.iter().chain(&[None]).any(|node| locator::is_overlay_name(name, *node)) || in_vpn(&url) {
        return None;
    }
    Some(match question {
        Question::Who => locator::info_urls(host),
        Question::Health | Question::Metrics => {
            if !matches!(url.scheme(), "http" | "https") || url.set_username("").and_then(|()| url.set_password(None)).is_err() {
                return Some(Vec::new());
            }
            let route = if matches!(question, Question::Health) { "health" } else { "metrics" };
            let below = format!("{}/{route}", url.path().trim_end_matches('/'));
            url.set_path(&below);
            url.set_query(None);
            url.set_fragment(None);
            vec![url.into()]
        }
    })
}

/// The client for `question`. Who a machine is may be asked at two addresses, so each gets less time to connect.
fn asker(question: Question) -> Option<reqwest::blocking::Client> {
    let limit = Duration::from_secs(3);
    reqwest::blocking::Client::builder()
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(if matches!(question, Question::Who) { Duration::from_secs(1) } else { limit })
        .timeout(limit)
        .build()
        .ok()
}

/// Whether the model server at `host`, on `port` unless it names one, answers `GET /health` (any answer below
/// 500 counts: the model gate answers 401 to a caller without its token and is up). One that may not be asked
/// ([`asked_at`]) counts as up while this machine is on the overlay: `ragon` finds out. `node_file` is this
/// client's `node.json`.
fn host_base(host: &str, port: u16) -> String {
    if host.contains("://") {
        host.to_string()
    } else if host.parse::<Ipv6Addr>().is_ok() {
        format!("http://[{host}]:{port}")
    } else if host.strip_suffix(']').is_some() || !host.contains(':') {
        format!("http://{host}:{port}")
    } else {
        format!("http://{host}")
    }
}

pub fn model_answers(host: &str, port: u16, known: &[Option<&Node>], node_file: &Path) -> bool {
    let base = host_base(host, port);
    let Some(urls) = asked_at(Question::Health, &base, known, |url| vpn::leads_to(url, node_file)) else { return locator::overlay_up() };
    let Some(client) = asker(Question::Health) else { return false };
    let up = |url: String| client.get(url).send().is_ok_and(|answer| answer.status().as_u16() < 500);
    if urls.into_iter().any(up) {
        return true;
    }
    node_door(&client, &base).is_some_and(|door| up(format!("{door}/health")))
}

/// The door of the machine at `base`, when the web server there says that it is a node: its model port may be
/// closed to the network (tracker #2047), and any machine may have a web server at the door's port.
fn node_door(client: &reqwest::blocking::Client, base: &str) -> Option<String> {
    let door = locator::door_of(base)?;
    let info = client.get(format!("{door}{}", locator::INFO_PATH)).send().ok().filter(|answer| answer.status().is_success())?;
    let info: Value = serde_json::from_str(&read_bounded(info, 64 * 1024)?).ok()?;
    info["node_id"].as_str().is_some_and(|id| !id.is_empty()).then_some(door)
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HealthPool {
    Reported(usize),
    /// ragon-serve's answer; its metrics tell the pool.
    ReadMetrics,
    /// SGLang and vLLM answer with an empty body; the metrics settle it.
    Empty,
}

fn health_pool(body: &[u8]) -> Option<HealthPool> {
    if body.len() as u64 > HEALTH_BODY_MAX {
        return None;
    }
    let text = std::str::from_utf8(body).ok()?.trim();
    if text.is_empty() {
        return Some(HealthPool::Empty);
    }
    if text.eq_ignore_ascii_case("ok") {
        return Some(HealthPool::ReadMetrics);
    }
    let value: Value = serde_json::from_str(text).ok()?;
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
        if !rest.starts_with('{') && !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let (series, sample) = line.rsplit_once(char::is_whitespace)?;
        if series != "ragon:sessions" && !(series.starts_with("ragon:sessions{") && series.ends_with('}')) {
            return None;
        }
        let (whole, fraction) = sample.split_once('.').unwrap_or((sample, ""));
        if pool.is_some() || !whole.bytes().all(|b| b.is_ascii_digit()) || !fraction.bytes().all(|b| b == b'0') {
            return None;
        }
        pool = Some(parse_pool(whole)?);
    }
    pool
}

/// Whether these metrics are of an engine that has no session pool to report. ragon-serve writes `ragon:`
/// series beside the `sglang:` ones, so one `ragon:` series, readable or not, is a pool that is not known now.
/// SGLang may write no series before its first request: then the empty health answer alone tells.
fn reports_no_pool(health: HealthPool, metrics: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(metrics) else { return false };
    let has = |prefix: &str| text.lines().any(|line| line.trim_start().starts_with(prefix));
    !text.contains("ragon:") && (health == HealthPool::Empty || has("sglang:") || has("vllm:") || has("llamacpp:"))
}

/// LM Studio answers 200 to a route that it does not have, and says so in the body.
fn says_no_route(body: &[u8]) -> bool {
    let value = serde_json::from_slice::<Value>(body).ok();
    value.is_some_and(|value| value["error"].as_str().is_some_and(|error| error.starts_with("Unexpected endpoint or method")))
}

/// The live engine reports its allocated resident slots in the ragon:sessions gauge.
/// A configured limit can restrict admission, but cannot supply an unobserved capacity.
pub fn model_session_pool(host: &str, port: u16, configured: Option<usize>) -> SessionPool {
    model_session_pool_for(host, port, configured, &[], Path::new(""))
}

fn model_session_pool_for(
    host: &str,
    port: u16,
    configured: Option<usize>,
    known: &[Option<&Node>],
    node_file: &Path,
) -> SessionPool {
    let mut base = host_base(host, port);
    let ask = |base: &str, question, limit| probe_response_for(question, base, limit, known, node_file);
    let mut health = ask(&base, Question::Health, HEALTH_BODY_MAX);
    // Tracker #2483: the pool is asked where `model_answers` finds the health, the node's door included.
    if matches!(health, Err(SessionPool::Unanswered))
        && let Some(door) = asker(Question::Health).and_then(|client| node_door(&client, &base))
    {
        base = door;
        health = ask(&base, Question::Health, HEALTH_BODY_MAX);
    }
    let body = match health {
        Ok((200..300, body)) => body,
        // Tracker #2514: ragon-serve always has `/health`, so a server without the route (Ollama) has no pool of it.
        Ok((404, _)) => return SessionPool::NotReported,
        Ok(_) => return SessionPool::Unanswered,
        Err(pool) => return pool,
    };
    if says_no_route(&body) {
        return SessionPool::NotReported;
    }
    // ragon-serve says a plain `ok`: a server that answers an object may be without `/metrics` (llama.cpp).
    let object = body.trim_ascii_start().starts_with(b"{");
    let count = match health_pool(&body) {
        None => None,
        Some(HealthPool::Reported(pool)) => Some(pool),
        Some(health) => match ask(&base, Question::Metrics, METRICS_BODY_MAX) {
            Ok((200..300, metrics)) if reports_no_pool(health, &metrics) => return SessionPool::NotReported,
            Ok((200..300, metrics)) => metrics_pool(&metrics),
            // SGLang without `--enable-metrics` has no such route; ragon-serve always has it.
            Ok((404, _)) if health == HealthPool::Empty => return SessionPool::NotReported,
            // llama.cpp without `--metrics` says 501.
            Ok((404 | 501, _)) if object => return SessionPool::NotReported,
            Ok(_) => None,
            Err(pool) => return pool,
        },
    };
    count.filter(|count| *count <= configured.unwrap_or(SESSION_POOL_MAX)).map_or(SessionPool::Unanswered, SessionPool::Known)
}

/// The status and the body of the answer to `question`, else what is known of the pool without one.
fn probe_response_for(
    question: Question,
    base: &str,
    limit: u64,
    known: &[Option<&Node>],
    node_file: &Path,
) -> Result<(u16, Vec<u8>), SessionPool> {
    let urls = asked_at(question, base, known, |url| vpn::leads_to(url, node_file)).ok_or(SessionPool::MayNotAsk)?;
    let sent = urls.into_iter().next().zip(asker(question)).and_then(|(url, client)| client.get(url).send().ok());
    let response = sent.ok_or(SessionPool::Unanswered)?;
    let status = response.status().as_u16();
    // It wants to know who asks, and nobody is told that before `ragon` has proved who is there.
    if matches!(status, 401 | 403) {
        return Err(SessionPool::MayNotAsk);
    }
    let mut body = Vec::new();
    match response.take(limit + 1).read_to_end(&mut body) {
        Ok(_) if body.len() as u64 <= limit => Ok((status, body)),
        _ => Err(SessionPool::Unanswered),
    }
}

/// Reads at most `limit` bytes of `body` as UTF-8 text. `None` when it is longer than `limit`, not
/// text, or unreadable.
pub fn read_bounded(body: impl std::io::Read, limit: usize) -> Option<String> {
    let mut bytes = Vec::new();
    body.take((limit as u64).saturating_add(1)).read_to_end(&mut bytes).ok()?;
    if bytes.len() > limit {
        return None;
    }
    String::from_utf8(bytes).ok()
}

struct Child_ {
    run_id: String,
    automation_id: String,
    thread_id: Option<String>,
    night: bool,
    early_stderr: Option<std::fs::File>,
    child: ragon_safegit::programs::Started,
}

/// Starts or reconnects to the shared server when a due heartbeat finds no listener.
pub type ConnectAppServer = Box<dyn Fn() -> Result<(), String> + Send + Sync>;

/// The model server a scheduler is given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelHost {
    pub url: String,
    /// Whether it is an address saved in a file (`vllm_host`), not one typed for this start.
    pub saved: bool,
}

impl ModelHost {
    /// From the variables that the launcher hands to a child (`configured_env` in ragon-rs/src/node.rs).
    pub fn given(env: &[(String, String)]) -> Option<ModelHost> {
        ModelHost::read(|name| env.iter().find(|(given, _)| given == name).map(|(_, value)| value.clone()))
    }

    fn read(value: impl Fn(&str) -> Option<String>) -> Option<ModelHost> {
        let url = value("DREAMFERENCE_VLLM_HOST").filter(|host| !host.is_empty())?;
        let saved = locator::is_saved(Some(&url), value(locator::SAVED_HOST_ENV).as_deref());
        Some(ModelHost { url, saved })
    }

    /// The `vllm_host` saved in the file that `DREAMFERENCE_CONFIG_PATH` names, else in the one of the person whose
    /// home is `home`. A scheduler that the system starts gets it from nobody. A repository's own file is not read:
    /// it may not choose a server.
    fn in_file(home: &Path) -> Option<ModelHost> {
        let named = std::env::var_os("DREAMFERENCE_CONFIG_PATH").filter(|path| !path.is_empty()).map(PathBuf::from);
        let path = named.unwrap_or_else(|| home.join(".config").join("dreamference").join("config.toml"));
        let file = std::fs::read_to_string(path).ok()?.parse::<toml_edit::DocumentMut>().ok()?;
        let host = file.get("vllm_host")?.as_str().filter(|host| !host.trim().is_empty())?;
        Some(ModelHost { url: locator::host_as_url(host), saved: true })
    }
}

/// The machine that the `saved` address stands for when that is not the machine at the address: as in
/// the launcher (`saved_host` and `confirmed` in ragon-rs/src/node.rs), this machine's own stands for
/// the `primary` it follows, and another node's for the primary which that one `follows`. An unattended
/// program does not browse, so a primary that is not `known` here is one that leads nowhere and says so.
fn stands_for(
    saved: &str,
    primary: Option<&str>,
    known: impl FnOnce() -> Option<Node>,
    is_here: impl FnOnce(&Node) -> bool,
    follows: impl FnOnce(&Node) -> Option<String>,
) -> Option<Node> {
    let url = reqwest::Url::parse(saved.trim()).ok()?;
    let address = url.host_str()?.trim_matches(['[', ']']).to_string();
    let at = Node { address, model_port: url.port_or_known_default()?, ..Node::default() };
    let local = locator::host_is_local(saved);
    let id = match primary {
        Some(id) if local || is_here(&at) => id.to_string(),
        _ if local => return None,
        _ => follows(&at)?,
    };
    let known = known();
    if id.is_empty() { known } else { Some(locator::its_primary(at, known, |_| Some(id))) }
}

/// The primary that the machine at the `saved` address says it follows, asked where and in the order the
/// launcher asks (`ask_who` in ragon-rs/src/auth/mod.rs). What it says only turns this program away from that
/// machine, to a primary that is known here or to none.
fn follows(saved: &str, known: &[Option<&Node>], node_file: &Path) -> Option<String> {
    let mut urls = asked_at(Question::Who, saved, known, |url| vpn::leads_to(url, node_file))?;
    urls.extend(locator::door_of(saved).iter().flat_map(|door| locator::info_urls(door)));
    let client = asker(Question::Who)?;
    for url in urls {
        let answer = client.get(url).send().ok().filter(|answer| answer.status().is_success());
        let text = answer.and_then(|answer| read_bounded(answer, 64 * 1024));
        let Some(info) = text.and_then(|text| serde_json::from_str::<Value>(&text).ok()) else { continue };
        let Some(own) = info["node_id"].as_str().filter(|id| !id.is_empty()) else { continue };
        return locator::followed(own, info["primary_id"].as_str(), info.get("follows").map(|said| said.as_str().unwrap_or_default())).map(str::to_string);
    }
    None
}

/// Whether every address of `node` is one of this machine's.
fn is_this_machine(node: &Node) -> bool {
    let found = (node.address.as_str(), node.model_port).to_socket_addrs();
    let found: Vec<IpAddr> = found.map(|found| found.map(|at| at.ip().to_canonical()).collect()).unwrap_or_default();
    !found.is_empty() && found.into_iter().all(|ip| ip.is_loopback() || is_own_address(ip))
}

/// Whether `ip` is an address of this machine: the system then sends from it to itself. Nothing is sent.
fn is_own_address(ip: IpAddr) -> bool {
    vpn::sent_from(ip) == Some(ip)
}

/// The machine's ProgramData folder from the system's known-folder API, never from the process
/// environment (`ProgramData` there is the caller's to set, and the machine's requirements are an
/// administrator's policy). `None` off Windows or when the API fails (the caller falls back to
/// `C:\ProgramData`).
#[cfg(windows)]
pub fn known_program_data() -> Option<PathBuf> {
    use std::ffi::{c_void, OsString};
    use std::os::windows::ffi::OsStringExt;

    #[repr(C)]
    struct Guid(u32, u16, u16, [u8; 8]);
    // FOLDERID_ProgramData {62AB5D82-FDC1-4DC3-A9DD-070D1D495D97}
    static FOLDERID_PROGRAM_DATA: Guid = Guid(0x62AB5D82, 0xFDC1, 0x4DC3, [0xA9, 0xDD, 0x07, 0x0D, 0x1D, 0x49, 0x5D, 0x97]);
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetKnownFolderPath(rfid: *const Guid, flags: u32, token: *mut c_void, path: *mut *mut u16) -> i32;
    }
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(pv: *mut c_void);
    }
    let mut path = std::ptr::null_mut::<u16>();
    // SAFETY: `path` is a valid out pointer; on success the API returns a NUL-terminated UTF-16
    // string that is freed with CoTaskMemFree (also when the call failed but returned memory).
    unsafe {
        let result = SHGetKnownFolderPath(&FOLDERID_PROGRAM_DATA, 0, std::ptr::null_mut(), &mut path);
        if path.is_null() {
            return None;
        }
        let directory = if result == 0 {
            let mut len = 0;
            while *path.add(len) != 0 {
                len += 1;
            }
            Some(PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(path, len))))
        } else {
            None
        };
        CoTaskMemFree(path.cast());
        directory
    }
}

#[cfg(not(windows))]
pub fn known_program_data() -> Option<PathBuf> {
    None
}

/// The system `requirements.toml` (`RAGON_REQUIREMENTS_TOML`, else the platform default; empty = none).
pub fn system_requirements_path() -> Option<PathBuf> {
    match std::env::var("RAGON_REQUIREMENTS_TOML") {
        Ok(val) if val.trim().is_empty() => None,
        Ok(val) => Some(PathBuf::from(val)),
        // As Codex and the web page read it: on Windows the administrator's file under ProgramData.
        Err(_) if cfg!(windows) => {
            let base = known_program_data().unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
            Some(base.join("OpenAI").join("Codex").join("requirements.toml"))
        }
        Err(_) => Some(PathBuf::from("/etc/codex/requirements.toml")),
    }
}

/// One `requirements.toml`: `Ok(None)` where there is none. A file that is there and cannot be read
/// whole (no access, not a regular file, not UTF-8, not TOML, a table or list of another type) is an
/// error, and whoever asked keeps off everything such a file can restrict.
pub fn read_requirements_file(path: &Path) -> Result<Option<toml::Table>, String> {
    use std::io::ErrorKind;
    if let Err(error) = std::fs::symlink_metadata(path) {
        return match error.kind() {
            ErrorKind::NotFound | ErrorKind::NotADirectory => Ok(None),
            _ => Err(error.to_string()),
        };
    }
    // Followed through a link, as Codex follows it; a pipe is never opened.
    if !std::fs::metadata(path).map_err(|error| error.to_string())?.is_file() {
        return Err("it is not a regular file".into());
    }
    let raw = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    let table = raw.parse::<toml::Table>().map_err(|error| error.message().to_owned())?;
    for name in ["features", "feature_requirements"] {
        if table.get(name).is_some_and(|value| !value.is_table()) {
            return Err(format!("`{name}` is not a table"));
        }
    }
    if table.get("allowed_approval_policies").is_some_and(|value| !value.is_array()) {
        return Err("`allowed_approval_policies` is not a list".into());
    }
    Ok(Some(table))
}

/// Why what `path` can restrict is off, in words for the person; `why` is [`read_requirements_file`]'s error.
pub fn requirements_unread(path: &Path, why: &str) -> String {
    format!("{} could not be read, so what it can restrict is off: {why}", path.display())
}

/// [`requirements_unread`] for the first of `paths` that cannot be read; None when all can.
pub fn requirements_fault(paths: impl IntoIterator<Item = PathBuf>) -> Option<String> {
    paths.into_iter().find_map(|path| Some(requirements_unread(&path, &read_requirements_file(&path).err()?)))
}

/// Whether one `requirements.toml` keeps automations off: it cannot be read, or
/// [`requirements_table_disables_automations`].
pub fn requirements_disable_automations(path: &Path) -> bool {
    read_requirements_file(path).map_or(true, |table| table.is_some_and(|table| requirements_table_disables_automations(&table)))
}

/// Whether a `requirements.toml` that was read sets `in_app_local_automation` to anything but `true`,
/// under `[features]` or `[feature_requirements]`: a value of the wrong type (a string, a number)
/// counts as off, never as absent.
pub fn requirements_table_disables_automations(table: &toml::Table) -> bool {
    ["features", "feature_requirements"]
        .iter()
        .filter_map(|name| table.get(*name)?.get("in_app_local_automation"))
        .any(|value| value.as_bool() != Some(true))
}

/// The machine the scheduler runs on.
pub struct HostMachine {
    home: PathBuf,
    night_dir: PathBuf,
    /// The configured model server; [`HostMachine::model_server`] says which one is used.
    model_host: Option<ModelHost>,
    model_port: u16,
    /// Sessions the node's engine was launched with; `/health` only says `ok`.
    session_pool: Option<usize>,
    /// The runner executable beside Ragon, or explicit argv for a synthetic machine.
    run_one: Vec<OsString>,
    /// Optional explicit command line for `ragon-admin` (Night Shift window runner).
    night_admin: Option<Vec<OsString>>,
    /// Optional explicit path to `ragon` (Night Shift template queue writer).
    ragon_bin: Option<PathBuf>,
    /// Optional explicit shared `ragon app-server` socket (or endpoint file on Windows).
    app_server_socket: Option<PathBuf>,
    connect_app_server: Option<ConnectAppServer>,
    codex_home: PathBuf,
    /// Extra `requirements.toml` files read besides `<codex_home>/requirements.toml`.
    requirements_paths: Vec<PathBuf>,
    children: Vec<Child_>,
    /// The place of the run that starts next, held in the machine's queue of agent runs.
    held: Option<Held>,
    /// Where a program without a folder is looked for: this process's `PATH`.
    search_path: OsString,
}

impl HostMachine {
    pub fn new(home: &Path, codex_home: &Path) -> Self {
        let model_port = std::env::var("DREAMFERENCE_VLLM_PORT").ok().and_then(|port| port.parse().ok()).unwrap_or(8000);
        let run_one = std::env::current_exe().ok().map(|exe| runner_beside_launcher(&exe).into_os_string()).into_iter().collect();
        Self {
            home: home.to_path_buf(),
            night_dir: codex_home.join("night"),
            model_host: ModelHost::read(|name| std::env::var(name).ok()).or_else(|| ModelHost::in_file(home)),
            model_port,
            session_pool: configured_session_pool(),
            run_one,
            night_admin: None,
            ragon_bin: None,
            app_server_socket: None,
            connect_app_server: None,
            codex_home: codex_home.to_path_buf(),
            requirements_paths: system_requirements_path().into_iter().collect(),
            children: Vec::new(),
            held: None,
            search_path: std::env::var_os("PATH").unwrap_or_default(),
        }
    }

    /// Sets the shared `ragon app-server` socket (or Windows endpoint file) for live thread probes
    /// and heartbeat turns (`ragon web` supplies `server.app_server.socket()`).
    pub fn with_app_server_socket(mut self, socket: Option<PathBuf>) -> Self {
        self.app_server_socket = socket;
        self
    }

    /// Uses the host's shared lifecycle for cold starts instead of spawning a private server.
    pub fn with_app_server_connector(mut self, connect: Option<ConnectAppServer>) -> Self {
        self.connect_app_server = connect;
        self
    }

    /// Sets the session pool the engine was launched with (tests, and a caller that knows it).
    pub fn with_session_pool(mut self, pool: Option<usize>) -> Self {
        self.session_pool = pool;
        self
    }

    /// Uses the same configured model endpoint as the caller's app-server.
    pub fn with_model_host(mut self, host: Option<ModelHost>) -> Self {
        if host.is_some() {
            self.model_host = host;
        }
        self
    }

    /// Replaces the system `requirements.toml` paths (tests).
    pub fn with_requirements_paths(mut self, paths: Vec<PathBuf>) -> Self {
        self.requirements_paths = paths;
        self
    }

    /// Where the runs' model calls go, read again for each run: the configured server, else on a
    /// client its session's primary or the one it remembers, else loopback, which on the primary is the door itself.
    /// A saved address may stand for another machine ([`stands_for`]). With the machine, unless the
    /// address is used as it was configured.
    fn model_server(&self) -> (String, Option<Node>) {
        let node = match &self.model_host {
            Some(host) if host.saved => {
                let follows = |_: &Node| follows(&host.url, &[self.remembered().as_ref()], &self.node_file());
                stands_for(&host.url, locator::own_role().primary.as_deref(), || self.known_primary(), is_this_machine, follows)
            }
            Some(_) => None,
            None => self.known_primary(),
        };
        let url = match (&node, &self.model_host) {
            (Some(node), _) => node.model_url(),
            (None, Some(host)) => host.url.clone(),
            (None, None) => format!("http://{}:{}", Ipv4Addr::LOCALHOST, self.model_port),
        };
        (url, node)
    }

    fn model_url(&self) -> String {
        self.model_server().0
    }

    /// The node this client remembers.
    fn remembered(&self) -> Option<Node> {
        locator::remembered_at(&self.node_file())
    }

    fn node_file(&self) -> PathBuf {
        self.codex_home.join(locator::NODE_FILE)
    }

    /// The primary of this client: the one of the session that started the scheduler, else the one
    /// this client remembers; `None` on a primary.
    fn known_primary(&self) -> Option<Node> {
        locator::remote_node_beside(self.remembered())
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

    /// Replaces the `PATH` in which `ragon-admin` is looked for (tests).
    pub fn with_search_path(mut self, path: impl Into<OsString>) -> Self {
        self.search_path = path.into();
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
        self.installed_admin().unwrap_or_else(|| vec![OsString::from(ADMIN_NAME)])
    }

    /// The `ragon-admin` of this machine's Ragon; None where only the client is installed.
    fn installed_admin(&self) -> Option<Vec<OsString>> {
        if let Some(explicit) = &self.night_admin {
            return Some(explicit.clone());
        }
        if let Some(env_bin) = std::env::var_os("RAGON_ADMIN_BIN").filter(|s| !s.is_empty()) {
            return Some(vec![env_bin]);
        }
        let mut own = vec![
            self.home.join(".local/bin").join(ADMIN_NAME),
            self.home.join(".local/share/dreamference/venv/bin").join(ADMIN_NAME),
        ];
        own.extend(self.run_one.first().map(|first| Path::new(first).with_file_name(ADMIN_NAME)));
        let on_path = || ragon_safegit::programs::find_in(ADMIN_NAME, Some(&self.search_path));
        // One that cannot run is named only when no other can, so that its error is shown.
        let found = own.iter().find(|path| runner_is_executable(path)).cloned().or_else(on_path);
        found.or_else(|| own.into_iter().find(|path| path.exists())).map(|path| vec![path.into_os_string()])
    }

    /// The `ragon-admin` that keeps the queue of agent runs. A primary runs Linux (R7); a single
    /// macOS or Windows machine starts its automations as it did before there was a queue (OP25).
    fn queue_admin(&self) -> Option<Vec<OsString>> {
        if cfg!(target_os = "linux") { self.installed_admin() } else { None }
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
                if entry.night || !status.success() {
                    let _ = store.edit_run(|| {
                        let mut rec = store.load_run(&entry.automation_id, &entry.run_id).map_err(|_| ())?;
                        if !matches!(rec.state, RunState::Starting | RunState::Running | RunState::NeedsApproval) {
                            return Err(());
                        }
                        rec.ended_at_ms = Some(now);
                        if status.success() {
                            rec.state = RunState::Done;
                            rec.findings = false;
                            rec.archived = true;
                        } else {
                            rec.state = RunState::Failed;
                            rec.findings = true;
                            rec.archived = false;
                            let runner = if entry.night { "night runner" } else { "automation runner" };
                            rec.error = Some(
                                entry.early_stderr.as_mut().and_then(stderr_tail)
                                    .unwrap_or_else(|| format!("{runner} exited with {status}")),
                            );
                            if !entry.night {
                                rec.report_eligible = false;
                            }
                        }
                        Ok(rec)
                    });
                }
                false
            }
            Err(_) => false,
        });
    }

    /// Queues today's templates for a manually started Night Shift round.
    pub fn queue_due_night_templates(&self, repo: Option<&Path>) -> Result<Vec<String>, String> {
        if primary_of_node(&self.home).is_some() {
            return Ok(Vec::new());
        }
        let store = AutomationStore::new(&self.codex_home);
        let now = crate::serve::now_ms();
        let tz = local_timezone();
        let today = local_date_iso(now, &tz).map_err(|err| err.to_string())?;
        let midnight = resolve_anchor_ms(&Sidecar { anchor: Some(today.clone()), ..Sidecar::default() }, &tz, now)
            .map_err(|err| err.to_string())?;
        let templates = store.list().map_err(|err| err.to_string())?;
        let machine = machine_name(&self.home);
        let mut notes = Vec::new();
        for template in templates {
            if !template.is_active()
                || !template.sidecar.is_night()
                || template.sidecar.role != Some(NightRole::Template)
                || template.sidecar.node.as_deref().is_some_and(|node| node != machine)
                || template.sidecar.last_queued.as_deref() == Some(today.as_str())
            {
                continue;
            }
            let Some(file) = &template.file else { continue };
            if repo.is_some_and(|root| {
                file.cwds.first().is_none_or(|cwd| {
                    let path = Path::new(cwd);
                    path != root && path.canonicalize().ok().zip(root.canonicalize().ok())
                        .is_none_or(|(path, root)| path != root)
                })
            }) {
                continue;
            }
            let scheduled = resolve_anchor_ms(&template.sidecar, &tz, file.created_at)
                .and_then(|anchor| next_due_time(&file.rrule, &tz, anchor, midnight - 1, None));
            let scheduled = match scheduled {
                Ok(Some(at)) if local_date_iso(at, &tz).as_deref().ok() == Some(today.as_str()) => at,
                Ok(_) => continue,
                Err(err) => {
                    notes.push(format!("Repeating task {} not queued: {err}", file.id));
                    continue;
                }
            };
            let record = RunRecord::starting(make_run_id(now), &file.id, scheduled, now, Some(machine.clone()));
            match self.start_night_template(file, &template.sidecar, &record) {
                Ok(Some(line)) => notes.push(line),
                Ok(None) => {}
                Err(err) => notes.push(format!("Repeating task {} not queued: {err}", file.id)),
            }
        }
        Ok(notes)
    }

    fn start_night_template(&self, file: &AutomationFile, sidecar: &Sidecar, record: &RunRecord) -> Result<Option<String>, String> {
        let Some(repo) = file.cwds.first() else {
            return Err("night template automation has no repository in cwds".to_string());
        };
        let store = AutomationStore::new(&self.codex_home);
        // The scheduler and a manually started round can both reach this template.
        let lock = OpenOptions::new().create(true).truncate(false).write(true)
            .open(store.sidecar_toml_path(&file.id).with_file_name("night-template.lock"))
            .map_err(|err| format!("could not open the template lock: {err}"))?;
        lock.lock().map_err(|err| format!("could not lock the template: {err}"))?;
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
            return Ok(None);
        }

        let ragon = self.resolve_ragon();
        let mut cmd = ragon_safegit::programs::given(&ragon).map_err(|err| format!("could not run {}: {err}", ragon.display()))?;
        cmd.args(["night", "add"]);
        if let Some(test) = sidecar.test.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            cmd.args(["--test", test]);
        }
        if let Some(best_of) = sidecar.best_of {
            cmd.args(["--best-of", &best_of.to_string()]);
        }
        // After `--`: a prompt that starts with a dash is still the task, never an option.
        cmd.arg("--")
            .arg(&file.prompt)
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
            store.save_sidecar(&file.id, &updated_sidecar)
                .map_err(|err| format!("queued the task but could not save its date: {err}"))?;
        }

        let mut done = record.clone();
        done.state = RunState::Done;
        done.ended_at_ms = Some(crate::serve::now_ms());
        done.night_task_id = task_id;
        done.final_message = trimmed.lines().next().map(str::to_string);
        done.findings = false;
        done.archived = true;
        store.save_run(&done).map_err(|err| format!("could not save template run record: {err}"))?;
        Ok(done.final_message)
    }

    fn start_night_window(&mut self, file: &AutomationFile, sidecar: &Sidecar, record: &RunRecord) -> Result<(), String> {
        let admin_argv = self.resolve_night_admin();
        let (program, base_args) = admin_argv.split_first().ok_or_else(|| "no night runner is configured".to_string())?;
        let mut command = ragon_safegit::programs::given(program).map_err(|err| format!("could not run {}: {err}", program.to_string_lossy()))?;
        command.args(base_args).args(["night", "run"]);
        if let Some(end) = sidecar.effective_window_end() {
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
            .env("DREAMFERENCE_VLLM_HOST", self.model_url())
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
            thread_id: None,
            night: true,
            early_stderr: None,
            child,
        });
        Ok(())
    }

    fn candidate_app_server_sockets(&self) -> Vec<PathBuf> {
        if let Some(sock) = &self.app_server_socket {
            return vec![sock.clone()];
        }
        if let Some(env_sock) = std::env::var_os("RAGON_APP_SERVER_SOCKET").filter(|s| !s.is_empty()) {
            return vec![PathBuf::from(env_sock)];
        }
        #[cfg(unix)]
        {
            // Match `ragon_web_server::app_server::socket_for`: a second home never shares the
            // machine owner's `$XDG_RUNTIME_DIR/ragon/app-server.sock`.
            let web_sock = if is_owner_home(&self.codex_home, &self.home) {
                match std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
                    Some(dir) => PathBuf::from(dir).join("ragon/app-server.sock"),
                    None => self.codex_home.join("web/run/app-server.sock"),
                }
            } else {
                self.codex_home.join("web/run/app-server.sock")
            };
            vec![
                web_sock,
                self.codex_home.join("app-server-control/app-server-control.sock"),
            ]
        }
        #[cfg(not(unix))]
        {
            vec![self.codex_home.join("web/run/app-server.endpoint")]
        }
    }

    fn probe_live_thread(&self, thread_id: &str) -> Option<Result<Value, String>> {
        for candidate in self.candidate_app_server_sockets() {
            if !candidate.exists() {
                continue;
            }
            if let Some(result) = ws_probe_thread_read(&candidate, thread_id) {
                return Some(result);
            }
        }
        None
    }

    fn heartbeat_blocker(&self, file: &AutomationFile, sidecar: &Sidecar) -> Option<String> {
        let local_machine = machine_name(&self.home);
        if let Some(owner) = sidecar.node.as_deref().filter(|n| !n.is_empty())
            && owner != local_machine
        {
            return Some(format!("automation owner mismatch: owned by {owner}"));
        }
        let Some(tid) = file.target_thread_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            return Some("heartbeat automation requires target_thread_id".to_string());
        };
        if has_rollout_for_thread(&self.codex_home.join("archived_sessions"), tid, 0)
            && !has_rollout_for_thread(&self.codex_home.join("sessions"), tid, 0)
        {
            // Q9: a chat archived from Desktop or the TUI pauses its heartbeats once, instead of
            // skipping on every tick and raising the three-skip alert.
            let _ = crate::pause_heartbeats_for_thread(
                &self.codex_home,
                Some(&local_machine),
                tid,
                crate::serve::now_ms(),
            );
            return Some("target thread is archived".to_string());
        }
        if let Some(foreign_dev) = foreign_sync_thread_owner(&self.codex_home, tid, &local_machine)
            && !has_rollout_for_thread(&self.codex_home.join("sessions"), tid, 0)
        {
            return Some(format!(
                "thread owner mismatch: target thread is owned by another device ({foreign_dev})"
            ));
        }
        let mut probe = self.probe_live_thread(tid);
        if probe.is_none()
            && let Some(connect) = &self.connect_app_server
        {
            if let Err(reason) = connect() {
                eprintln!("ragon automations: shared app-server unavailable: {reason}");
                return Some(REASON_NO_LIVE_APP_SERVER.to_string());
            }
            probe = self.probe_live_thread(tid);
        }
        match probe {
            Some(Ok(thread)) => {
                check_live_thread_admission(&thread, &self.codex_home, &local_machine, file)
            }
            Some(Err(err)) => {
                let lower = err.to_ascii_lowercase();
                if lower.contains("not found")
                    || lower.contains("no such thread")
                    || lower.contains("unknown thread")
                    || lower.contains("does not exist")
                {
                    Some(format!("target thread not found: {err}"))
                } else {
                    None
                }
            }
            // No shared app-server answers: the mid-turn state of the thread cannot be seen, and a
            // private server would race on the rollout another process may be writing.
            None => Some(REASON_NO_LIVE_APP_SERVER.to_string()),
        }
    }
}

impl Machine for HostMachine {
    fn airgapped(&self, file: Option<&AutomationFile>) -> bool {
        let on = |resolved: ragon_airgapped::Resolved| resolved.level != ragon_airgapped::Level::Off || !resolved.invalid.is_empty();
        let folders = file.map(|file| file.cwds.as_slice()).unwrap_or_default();
        let thread = file.and_then(|file| file.target_thread_id.as_deref());
        on(ragon_airgapped::resolve_automation_in(&self.home))
            || folders.iter().any(|folder| on(ragon_airgapped::resolve_automation_in(Path::new(folder))))
            || thread.is_some_and(|thread| on(ragon_airgapped::resolve_automation_thread_in(thread, &self.home)))
    }

    fn local_timezone(&self) -> Option<String> {
        iana_time_zone::get_timezone().ok()
    }

    fn refresh(&mut self) {
        self.held = None;
        self.reap();
    }

    fn identity(&self) -> Option<String> {
        node_identity(&self.home)
    }

    fn automations_disabled(&self) -> bool {
        self.requirements_paths
            .iter()
            .cloned()
            .chain(std::iter::once(self.codex_home.join("requirements.toml")))
            .any(|path| requirements_disable_automations(&path))
    }

    /// A machine without `ragon-admin` is a client: it has no queue, as it has no Night Shift.
    fn place(&mut self, run_id: &str) -> Place {
        self.held = None;
        let Some(admin) = self.queue_admin() else { return Place::Start };
        let path = self.night_env_path(Path::new(admin.first().map_or(OsStr::new(""), |program| program)));
        let (place, held) = place::ask(&admin, &self.home, &path, run_id);
        self.held = held;
        place
    }

    fn leave(&mut self, run_id: &str) {
        self.held = None;
        if let Some(admin) = self.queue_admin() {
            let path = self.night_env_path(Path::new(admin.first().map_or(OsStr::new(""), |program| program)));
            place::leave(&admin, &self.home, &path, run_id);
        }
    }

    fn running(&self, night: bool) -> usize {
        self.children.iter().filter(|entry| entry.night == night).count()
    }

    fn automation_running(&self, automation_id: &str) -> bool {
        self.children.iter().any(|entry| entry.automation_id == automation_id)
    }

    fn thread_running(&self, thread_id: &str) -> bool {
        self.children
            .iter()
            .any(|entry| entry.thread_id.as_deref() == Some(thread_id))
    }

    fn thread_mid_turn(&self, thread_id: &str) -> bool {
        matches!(
            self.probe_live_thread(thread_id),
            Some(Ok(thread)) if thread.pointer("/status/type").and_then(Value::as_str) == Some("active")
        )
    }

    fn benchmark(&self) -> Option<String> {
        // A Mac's GPU lock is a file only the wave 2 probe reads; without it a run would start beside a benchmark.
        let probe_locks = cfg!(target_os = "macos") || crate::service::wave2_enabled(&self.codex_home);
        benchmark_reason(&self.night_dir, &self.home, probe_locks)
    }

    fn session_pool(&self) -> SessionPool {
        let (url, node) = self.model_server();
        model_session_pool_for(
            &url,
            self.model_port,
            self.session_pool,
            &[node.as_ref(), self.remembered().as_ref()],
            &self.node_file(),
        )
    }

    fn model_up(&self) -> bool {
        let (url, node) = self.model_server();
        model_answers(&url, self.model_port, &[node.as_ref(), self.remembered().as_ref()], &self.node_file())
    }

    /// Names the primary that this machine follows and that nothing here leads to.
    fn model_down_reason(&self) -> String {
        match self.model_server().1 {
            Some(node) if node.leads_nowhere() => format!("{REASON_MODEL_DOWN}: {}", node.name),
            _ => REASON_MODEL_DOWN.to_string(),
        }
    }

    fn project_problem(&self, file: &AutomationFile) -> Option<String> {
        file.cwds.iter().find(|cwd| !Path::new(cwd).is_dir()).map(|cwd| format!("project not found: {cwd}"))
    }

    /// A node starts no new run. Its Night Shift window still works off the tasks it already holds.
    fn launch_blocker(&self, file: &AutomationFile, sidecar: &Sidecar) -> Option<String> {
        let window = sidecar.is_night() && sidecar.role != Some(NightRole::Template);
        if !window && let Some(primary) = primary_of_node(&self.home) {
            return Some(node_refusal(&primary));
        }
        if file.kind == AutomationKind::Heartbeat {
            return self.heartbeat_blocker(file, sidecar);
        }
        None
    }

    fn run_alive(&self, record: &RunRecord) -> bool {
        self.children.iter().any(|entry| entry.run_id == record.run_id)
    }

    fn start(&mut self, file: &AutomationFile, sidecar: &Sidecar, record: &RunRecord) -> Result<(), String> {
        self.start_project(file, sidecar, record, 0)
    }

    fn start_project(&mut self, file: &AutomationFile, sidecar: &Sidecar, record: &RunRecord, project_index: usize) -> Result<(), String> {
        let held = self.held.take();
        self.reap();
        if sidecar.is_night() {
            if sidecar.role == Some(NightRole::Template) {
                return self.start_night_template(file, sidecar, record).map(|_| ());
            }
            return self.start_night_window(file, sidecar, record);
        }
        let (program, args) = self.run_one.split_first().ok_or_else(|| "no runner is configured".to_string())?;
        let mut command = ragon_safegit::programs::given(program).map_err(|err| format!("could not run {}: {err}", program.to_string_lossy()))?;
        command.args(args).arg(&record.run_id)
            .env("HOME", &self.home)
            .env("CODEX_HOME", &self.codex_home)
            .env("RAGON_AUTOMATION_ID", &file.id)
            .env("DREAMFERENCE_VLLM_HOST", self.model_url());
        if project_index != 0 {
            command.arg("--cwd-index").arg(project_index.to_string());
        }
        if let Some(sock) = &self.app_server_socket {
            command.env("RAGON_APP_SERVER_SOCKET", sock);
        }
        // A pipe can fill during the run or stay open in a descendant after the runner exits.
        let early_stderr = tempfile::tempfile().ok();
        let stderr = early_stderr
            .as_ref()
            .and_then(|file| file.try_clone().ok())
            .map_or_else(Stdio::null, Stdio::from);
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr)
            .spawn()
            .map_err(|err| format!("the runner could not be started: {err}"))?;
        let thread_id = (file.kind == AutomationKind::Heartbeat)
            .then(|| file.target_thread_id.clone())
            .flatten();
        self.children.push(Child_ {
            run_id: record.run_id.clone(),
            automation_id: file.id.clone(),
            thread_id,
            night: false,
            early_stderr,
            child,
        });
        if let Some(held) = held {
            held.started();
        }
        Ok(())
    }
}

fn stderr_tail(file: &mut std::fs::File) -> Option<String> {
    let len = file.seek(std::io::SeekFrom::End(0)).ok()?;
    file.seek(std::io::SeekFrom::Start(len.saturating_sub(4096))).ok()?;
    let mut bytes = Vec::new();
    file.take(4096).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let reason = text.trim();
    let skip = reason.chars().count().saturating_sub(500);
    (!reason.is_empty()).then(|| reason.chars().skip(skip).collect())
}

fn has_rollout_for_thread(dir: &Path, thread_id: &str, depth: usize) -> bool {
    if depth > 4 || !dir.is_dir() {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let suffix_jsonl = format!("-{thread_id}.jsonl");
    let suffix_zst = format!("-{thread_id}.jsonl.zst");
    let prefix_revert = format!("-{thread_id}_");
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        let path = entry.path();
        if ft.is_dir() {
            if has_rollout_for_thread(&path, thread_id, depth + 1) {
                return true;
            }
        } else if ft.is_file()
            && let Some(name) = path.file_name().and_then(|n| n.to_str())
            && name.starts_with("rollout-")
            && (name.ends_with(&suffix_jsonl)
                || name.ends_with(&suffix_zst)
                || name.contains(&prefix_revert))
        {
            return true;
        }
    }
    false
}

fn local_sync_device_id(codex_home: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(codex_home.join("sync/device.toml")).ok()?;
    for line in raw.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        let Some((k, v)) = trimmed.split_once('=') else { continue };
        if matches!(k.trim(), "device" | "id" | "device_id") {
            let unquoted = v.trim().trim_matches('"').trim_matches('\'').trim();
            if !unquoted.is_empty() {
                return Some(unquoted.to_string());
            }
        }
    }
    None
}

fn foreign_sync_thread_owner(
    codex_home: &Path,
    thread_id: &str,
    local_machine: &str,
) -> Option<String> {
    let rollouts_dir = codex_home.join("sync/hub/rollouts");
    let entries = std::fs::read_dir(rollouts_dir).ok()?;
    let local_sync = local_sync_device_id(codex_home);
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else { continue };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else { continue };
        if val.get("thread").and_then(Value::as_str) != Some(thread_id) {
            continue;
        }
        let owner = val
            .get("device")
            .or_else(|| val.get("owner"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        if owner != local_machine && local_sync.as_deref() != Some(owner) {
            return Some(owner.to_string());
        }
    }
    None
}

fn store_owner_account(codex_home: &Path) -> Option<String> {
    let read_json = |p: PathBuf| {
        std::fs::read_to_string(p)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    };
    if let Some(v) = read_json(codex_home.join("web/served-account.json"))
        && let Some(uid) = v.get("user_id").and_then(Value::as_str).filter(|s| !s.is_empty())
    {
        return Some(uid.to_string());
    }
    let primary = ragon_primary_store::primary(codex_home).ok()??;
    ragon_primary_store::read_bound(codex_home, &primary).ok()??
        .pointer("/tokens/account_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn check_live_thread_admission(
    thread: &Value,
    codex_home: &Path,
    local_machine: &str,
    file: &AutomationFile,
) -> Option<String> {
    if let Some(envs) = thread.get("environments").and_then(Value::as_array)
        && envs.iter().any(|env| {
            env.get("environmentId")
                .or_else(|| env.get("environment_id"))
                .and_then(Value::as_str)
                .is_some_and(|id| id != "local")
        })
    {
        return Some("remote-session threads are not supported on same-machine heartbeats".to_string());
    }
    if thread.get("remote") == Some(&Value::Bool(true))
        || thread.pointer("/extra/remoteSession") == Some(&Value::Bool(true))
        || thread.pointer("/extra/remote") == Some(&Value::Bool(true))
        || thread.get("source").and_then(Value::as_str) == Some("remote")
        || thread.pointer("/source/custom").and_then(Value::as_str) == Some("remote-session")
        || thread
            .get("cwd")
            .and_then(Value::as_str)
            .is_some_and(|cwd| cwd.contains("://"))
    {
        return Some("remote-session threads are not supported on same-machine heartbeats".to_string());
    }
    if thread.get("ephemeral") == Some(&Value::Bool(true))
        || thread
            .get("parentThreadId")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
    {
        return Some("target thread cannot be ephemeral or a subagent thread".to_string());
    }
    let thread_machine = thread
        .get("ownerNode")
        .or_else(|| thread.get("node"))
        .or_else(|| thread.get("machine"))
        .or_else(|| thread.pointer("/extra/ownerNode"))
        .or_else(|| thread.pointer("/extra/node"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if let Some(tm) = thread_machine
        && tm != local_machine
    {
        return Some(format!("thread owner mismatch: target thread is hosted on {tm}"));
    }
    let expected_owner = store_owner_account(codex_home).or_else(|| {
        file.extra
            .get("owner")
            .or_else(|| file.extra.get("account_id"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    });
    let thread_owner = thread
        .get("owner")
        .or_else(|| thread.get("accountId"))
        .or_else(|| thread.get("userId"))
        .or_else(|| thread.pointer("/extra/owner"))
        .or_else(|| thread.pointer("/extra/accountId"))
        .or_else(|| thread.pointer("/extra/userId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if let Some(to) = thread_owner {
        match expected_owner.as_deref() {
            Some(exp) if exp != to => {
                return Some(format!(
                    "thread owner mismatch: thread belongs to {to}, expected {exp}"
                ));
            }
            None if to != local_machine => {
                return Some(format!("thread owner mismatch: thread belongs to {to}"));
            }
            _ => {}
        }
    }
    if let Some(rollout_str) = thread.get("path").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        let rollout_path = Path::new(rollout_str);
        let canon_home = codex_home
            .canonicalize()
            .unwrap_or_else(|_| codex_home.to_path_buf());
        let resolved = rollout_path
            .canonicalize()
            .unwrap_or_else(|_| canonicalize_existing_prefix(&normalize_lexical(rollout_path)));
        if resolved.starts_with(canon_home.join("archived_sessions")) {
            return Some("target thread is archived".to_string());
        }
        if !resolved.starts_with(&canon_home) {
            return Some(
                "thread owner mismatch: target thread rollout is outside this user's home"
                    .to_string(),
            );
        }
    }
    None
}

/// Canonicalises the longest existing ancestor of `path` and re-appends the missing tail, so a
/// path that is not on disk (any more) still compares under a symlinked home (macOS `/tmp`, `/var`).
pub(crate) fn canonicalize_existing_prefix(path: &Path) -> PathBuf {
    for ancestor in path.ancestors() {
        if let Ok(real) = ancestor.canonicalize() {
            return match path.strip_prefix(ancestor) {
                Ok(tail) => real.join(tail),
                Err(_) => path.to_path_buf(),
            };
        }
    }
    path.to_path_buf()
}

/// A canonical path as git takes it. Windows canonicalizes to `\\?\C:\...` or `\\?\UNC\server\...`, which git
/// does not match with `C:/...` or `//server/...` in its own files.
pub(crate) fn git_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) => match rest.strip_prefix(r"UNC\") {
            Some(share) => format!(r"\\{share}"),
            None => rest.to_owned(),
        },
        None => text.into_owned(),
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn ws_probe_thread_read(endpoint: &Path, thread_id: &str) -> Option<Result<Value, String>> {
    use std::io::BufReader;

    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        let stream = UnixStream::connect(endpoint).ok()?;
        let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
        let writer = stream.try_clone().ok()?;
        ws_exchange_thread_read(BufReader::new(stream), writer, None, thread_id)
    }
    #[cfg(not(unix))]
    {
        use std::net::{SocketAddr, TcpStream};
        let port: u16 = std::fs::read_to_string(endpoint).ok()?.trim().parse().ok()?;
        let token = std::fs::read_to_string(endpoint.with_extension("token")).ok()?;
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let stream = TcpStream::connect_timeout(&addr, Duration::from_millis(1500)).ok()?;
        let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
        let writer = stream.try_clone().ok()?;
        ws_exchange_thread_read(
            BufReader::new(stream),
            writer,
            Some(token.trim()),
            thread_id,
        )
    }
}

fn ws_exchange_thread_read<R: std::io::Read, W: std::io::Write>(
    mut reader: std::io::BufReader<R>,
    mut writer: W,
    bearer: Option<&str>,
    thread_id: &str,
) -> Option<Result<Value, String>> {
    use std::io::BufRead;

    let auth_header = bearer
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    let req = format!(
        "GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n{auth_header}\r\n"
    );
    writer.write_all(req.as_bytes()).ok()?;
    writer.flush().ok()?;

    let mut status_line = String::new();
    reader.read_line(&mut status_line).ok()?;
    if !status_line.starts_with("HTTP/1.1 101") && !status_line.starts_with("HTTP/1.0 101") {
        return None;
    }
    let mut header_bytes = 0usize;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).ok()?;
        header_bytes = header_bytes.saturating_add(n);
        if n == 0 || header_bytes > 16 * 1024 {
            return None;
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
    }

    let send_frame = |writer: &mut W, opcode: u8, payload: &[u8]| -> std::io::Result<()> {
        let mask = [0x37u8, 0xfa, 0x21, 0x3d];
        let mut head = Vec::with_capacity(14);
        head.push(0x80 | (opcode & 0x0f));
        if payload.len() < 126 {
            head.push(0x80 | (payload.len() as u8));
        } else if payload.len() <= u16::MAX as usize {
            head.push(0x80 | 126);
            head.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            head.push(0x80 | 127);
            head.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        head.extend_from_slice(&mask);
        writer.write_all(&head)?;
        let masked: Vec<u8> = payload
            .iter()
            .enumerate()
            .map(|(i, b)| b ^ mask[i & 3])
            .collect();
        writer.write_all(&masked)?;
        writer.flush()
    };

    let init = json!({
        "id": 1,
        "method": "initialize",
        "params": {
            "clientInfo": {"name": "ragon-automations-sched", "title": null, "version": env!("CARGO_PKG_VERSION")},
            "capabilities": {"experimentalApi": true}
        }
    });
    send_frame(&mut writer, 0x1, init.to_string().as_bytes()).ok()?;

    let recv_json = |reader: &mut std::io::BufReader<R>, writer: &mut W| -> Option<Value> {
        let mut assembled = Vec::new();
        loop {
            let mut h = [0u8; 2];
            reader.read_exact(&mut h).ok()?;
            let fin = (h[0] & 0x80) != 0;
            let opcode = h[0] & 0x0f;
            let masked = (h[1] & 0x80) != 0;
            let mut len = (h[1] & 0x7f) as usize;
            if len == 126 {
                let mut ext = [0u8; 2];
                reader.read_exact(&mut ext).ok()?;
                len = u16::from_be_bytes(ext) as usize;
            } else if len == 127 {
                let mut ext = [0u8; 8];
                reader.read_exact(&mut ext).ok()?;
                len = usize::try_from(u64::from_be_bytes(ext)).ok()?;
            }
            if len > 4 * 1024 * 1024 {
                return None;
            }
            let mut mask = [0u8; 4];
            if masked {
                reader.read_exact(&mut mask).ok()?;
            }
            let mut data = vec![0u8; len];
            reader.read_exact(&mut data).ok()?;
            if masked {
                for (i, b) in data.iter_mut().enumerate() {
                    *b ^= mask[i & 3];
                }
            }
            match opcode {
                0x8 => return None,
                0x9 => {
                    let _ = send_frame(writer, 0xA, &data);
                }
                0xA => {}
                0x1 | 0x0 => {
                    if assembled.len().saturating_add(data.len()) > 4 * 1024 * 1024 {
                        return None;
                    }
                    assembled.extend_from_slice(&data);
                    if fin {
                        if let Ok(text) = std::str::from_utf8(&assembled)
                            && let Ok(val) = serde_json::from_str::<Value>(text)
                        {
                            return Some(val);
                        }
                        assembled.clear();
                    }
                }
                _ => {}
            }
        }
    };

    for _ in 0..32 {
        let msg = recv_json(&mut reader, &mut writer)?;
        if msg.get("id") == Some(&json!(1)) && msg.get("method").is_none() {
            if msg.get("error").is_some() {
                let _ = send_frame(&mut writer, 0x8, &[]);
                return None;
            }
            break;
        }
    }
    send_frame(&mut writer, 0x1, json!({"method": "initialized"}).to_string().as_bytes()).ok()?;
    let read_req = json!({
        "id": 2,
        "method": "thread/read",
        "params": {"threadId": thread_id}
    });
    send_frame(&mut writer, 0x1, read_req.to_string().as_bytes()).ok()?;

    let mut out = None;
    for _ in 0..32 {
        let msg = recv_json(&mut reader, &mut writer)?;
        if msg.get("id") == Some(&json!(2)) && msg.get("method").is_none() {
            out = Some(if let Some(err) = msg.get("error") {
                Err(err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("thread/read failed")
                    .to_string())
            } else {
                Ok(msg.pointer("/result/thread").cloned().unwrap_or(Value::Null))
            });
            break;
        }
    }
    let _ = send_frame(&mut writer, 0x8, &[]);
    out
}

/// Opens the lock file `path`, which stays when nobody holds it.
fn open_lock_file(path: &Path) -> std::io::Result<std::fs::File> {
    let (mut folder, mut file) = (std::fs::DirBuilder::new(), OpenOptions::new());
    folder.recursive(true);
    file.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        folder.mode(0o700);
        file.mode(0o600);
    }
    if let Some(parent) = path.parent() {
        folder.create(parent)?;
    }
    file.open(path)
}

/// Waits for the lock on `path` and holds it as long as the returned file lives.
pub(crate) fn lock_file(path: &Path) -> std::io::Result<std::fs::File> {
    let file = open_lock_file(path)?;
    file.lock()?;
    Ok(file)
}

/// Locked by the loop that runs on the store, and by nothing else.
fn loop_lock_path(store: &AutomationStore) -> PathBuf {
    store.sidecars_root().join(".scheduler.live")
}

/// Says that a loop runs on the store, as long as the returned file lives. The caller holds the
/// instance lock. `None` while a [`loop_runs`] looks at this moment: the next round tries again.
pub(crate) fn show_loop(store: &AutomationStore) -> Option<std::fs::File> {
    let file = open_lock_file(&loop_lock_path(store)).ok()?;
    file.try_lock().ok()?;
    Some(file)
}

/// Whether a loop runs on the store. The instance lock does not tell: others take it for a moment too.
/// Lookers share this lock, so none takes another for the loop; what cannot be told counts as no loop.
pub(crate) fn loop_runs(store: &AutomationStore) -> bool {
    std::fs::File::open(loop_lock_path(store)).is_ok_and(|file| matches!(file.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)))
}

/// Whether a scheduler runs the automations of the store whose `sidecars_root` this is: its loop holds
/// `.scheduler.lock`. The file is only opened, never made.
#[cfg(unix)]
pub fn scheduler_runs(sidecars_root: &Path) -> bool {
    use std::os::unix::io::AsRawFd;
    let Ok(file) = std::fs::File::open(sidecars_root.join(".scheduler.lock")) else { return false };
    // SAFETY: `flock` on a descriptor this function owns; a lock it gets is released when it is closed.
    let free = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0;
    !free && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock
}

/// See the Unix version. The holder shares the file with nobody, so opening it fails with a sharing violation.
#[cfg(windows)]
pub fn scheduler_runs(sidecars_root: &Path) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    std::fs::File::open(sidecars_root.join(".scheduler.lock")).is_err_and(|err| err.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
}

#[cfg(not(any(unix, windows)))]
pub fn scheduler_runs(_sidecars_root: &Path) -> bool {
    false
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

#[cfg(all(test, target_os = "linux"))]
mod lock_tests {
    use super::{lock_held_in, lock_held_with};

    const LOCK_LINE: &str = "1: FLOCK  ADVISORY  WRITE 1234 00:2a:5678 0 EOF\n";

    /// Feeds `lock_held_in` a read that shows the lock only from read number `from` (1-based).
    fn held_from(from: usize) -> (Option<bool>, usize) {
        let mut reads = 0;
        let held = lock_held_in("00:2a:5678", || {
            reads += 1;
            Some(if reads >= from { LOCK_LINE } else { "" }.to_string())
        });
        (held, reads)
    }

    #[test]
        fn lock_held_matches_mountinfo_device_when_st_dev_differs_on_btrfs() {
        use std::os::unix::fs::MetadataExt as _;

        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("scheduler.lock");
        std::fs::File::create(&lock).unwrap();
        let metadata = std::fs::metadata(&lock).unwrap();
        let minor = libc::minor(metadata.dev()) ^ 1;
        let inode = metadata.ino();
        let held = |device| lock_held_with(&lock, |path| {
            if path.starts_with("/proc/self/fdinfo/") {
                Some("mnt_id:\t62\n".into())
            } else if path == "/proc/self/mountinfo" {
                Some(format!("62 1 0:{minor} / /mount rw - btrfs none rw\n"))
            } else if path == "/proc/locks" {
                Some(format!("1: FLOCK ADVISORY WRITE 1234 00:{device:02x}:{inode} 0 EOF\n"))
            } else {
                None
            }
        });
        assert_eq!(held(minor), Some(true));
        assert_eq!(held(minor ^ 2), Some(false));
    }

    #[test]
    fn lock_held_reads_again_after_a_miss() {
        assert_eq!(held_from(5), (Some(true), 5));
    }

    #[test]
    fn lock_held_gives_up_after_five_misses() {
        assert_eq!(held_from(6), (Some(false), 5));
    }

    #[test]
    fn lock_held_stops_at_the_first_read_that_shows_it() {
        assert_eq!(held_from(1), (Some(true), 1));
    }

    #[test]
    fn lock_held_is_none_when_a_read_fails() {
        assert_eq!(lock_held_in("00:2a:5678", || None), None);
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod probe_tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn excessive_probe_output_is_unknown_and_an_existing_unknown_lock_defers_runs() {
        let _alone = crate::starts_programs();
        let mut command = Command::new("sh");
        command.args(["-c", "printf '123\n'; printf '%070000d' 0"]);
        assert_eq!(probe_lock(&mut command), None);
        let lock = tempfile::NamedTempFile::new().unwrap();
        assert!(gpu_lock_reason(lock.path(), |_| None).is_some());
        assert!(gpu_lock_reason(lock.path(), |_| Some(false)).is_none());
        let missing = lock.path().with_extension("absent");
        assert!(gpu_lock_reason(&missing, |_| panic!("missing locks need no probe")).is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn without_a_user_service_manager_there_is_no_benchmark_unit_to_ask_about() {
        let dir = tempfile::TempDir::new().unwrap();
        let missing = dir.path().join("no-systemctl");
        assert_eq!(swe_unit_reason(&missing, None), None);
        assert_eq!(swe_unit_reason(&missing, Some(dir.path())).as_deref(), Some(REASON_CANNOT_TELL));
    }

    #[test]
    fn a_gpu_lock_that_cannot_be_probed_holds_the_machine_only_with_wave2() {
        let _alone = crate::starts_programs();
        let home = tempfile::TempDir::new().unwrap();
        let night = home.path().join(".ragon/night");
        // A dangling link: the lock is there, and no probe can tell its state.
        std::os::unix::fs::symlink(home.path().join("gone"), home.path().join(".ragon-gpu.lock")).unwrap();
        assert_eq!(benchmark_reason(&night, home.path(), true).as_deref(), Some("the GPU lock state is unknown"));
        assert_ne!(benchmark_reason(&night, home.path(), false).as_deref(), Some("the GPU lock state is unknown"));
    }
}

#[cfg(test)]
mod tests {
    /// #5404: Windows canonicalizes to `\\?\C:\...`, which git does not match with the path of the entry.
    #[test]
    fn git_gets_a_canonical_windows_path_without_the_verbatim_prefix() {
        for (from, to) in [(r"\\?\C:\work\run", r"C:\work\run"), (r"\\?\UNC\server\share\run", r"\\server\share\run"), ("/srv/run", "/srv/run")] {
            assert_eq!(super::git_path(std::path::Path::new(from)), to);
        }
    }

    use super::*;

    #[cfg(unix)]
    #[test]
    fn dead_non_night_runner_allows_deletion() {
        use ragon_automations::{AutomationCreate, AutomationKind, AutomationStatus};

        let temp = tempfile::tempdir().unwrap();
        let store = AutomationStore::new(temp.path());
        let mut machine = HostMachine::new(temp.path(), temp.path());
        for (index, state) in [RunState::Starting, RunState::Running, RunState::NeedsApproval].into_iter().enumerate() {
            let id = format!("fixture-{index}");
            let file = AutomationFile::new(AutomationCreate {
                id: Some(id.clone()),
                kind: AutomationKind::Cron,
                name: id.clone(),
                prompt: "Fixture".into(),
                status: AutomationStatus::Active,
                rrule: "RRULE:FREQ=HOURLY;INTERVAL=1".into(),
                cwds: vec![temp.path().display().to_string()],
                target_thread_id: None,
                model: None,
                reasoning_effort: None,
                destination: None,
                extra: Default::default(),
            }, 1).unwrap();
            store.create(&file, None).unwrap();
            let mut record = RunRecord::starting("run-1", &id, 1, 1, None);
            record.state = state;
            record.report_eligible = true;
            store.save_run(&record).unwrap();
            let mut child = std::process::Command::new("sh").args(["-c", "exit 1"]).spawn().unwrap();
            child.wait().unwrap();
            machine.children.push(Child_ {
                run_id: record.run_id,
                automation_id: id.clone(),
                thread_id: None,
                night: false,
                early_stderr: None,
                child: child.into(),
            });
            machine.reap();
            assert!(machine.children.is_empty());
            let saved = store.load_run(&id, "run-1").unwrap();
            assert_eq!(saved.state, RunState::Failed);
            assert!(!saved.report_eligible, "{state:?}: a run without a result is not in the reports");
            store.remove_to_trash(&id, 2).unwrap();
        }
    }

    /// A home that holds the plain sign-in of `acct-alice` at `primary-one` and the record that binds it.
    fn signed_in_home(home: &Path) {
        let binding = serde_json::json!({
            "primary_id": "primary-one", "primary_name": "one", "authority_sha256": "ab".repeat(32), "kind": "account",
        });
        // Claims: sub acct-alice, org primary-one.
        let id = "eyJhbGciOiJub25lIn0.eyJzdWIiOiJhY2N0LWFsaWNlIiwiaHR0cHM6Ly9yYWdvbi5kZXYvYXV0aCI6eyJvcmciOiJwcmltYXJ5LW9uZSJ9fQ.sig";
        let entry = serde_json::json!({"tokens": {"id_token": id, "access_token": "fixture", "refresh_token": "fixture", "account_id": "acct-alice"}});
        std::fs::write(home.join("primary.json"), binding.to_string()).unwrap();
        std::fs::write(home.join("auth.json"), entry.to_string()).unwrap();
    }

    /// The homes in which nobody is signed in: an older file, no record, a record of another primary, a key's record.
    fn signed_out_homes() -> [(&'static str, fn(&Path)); 4] {
        fn edit(file: std::path::PathBuf, change: impl FnOnce(&mut Value)) {
            let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
            change(&mut doc);
            std::fs::write(file, doc.to_string()).unwrap();
        }
        [
            ("an older file", |home| edit(home.join("auth.json"), |doc| {
                *doc = serde_json::json!({"version": 2, "active": "primary-one", "entries": {"primary-one": doc.clone()}});
            })),
            ("no record", |home| std::fs::remove_file(home.join("primary.json")).unwrap()),
            ("another primary's record", |home| edit(home.join("primary.json"), |doc| doc["primary_id"] = serde_json::json!("primary-two"))),
            ("a key's record", |home| edit(home.join("primary.json"), |doc| {
                doc["kind"] = serde_json::json!("key");
                doc["key_mark"] = serde_json::json!("00");
            })),
        ]
    }

    #[test]
    fn the_store_belongs_to_the_account_of_the_bound_sign_in() {
        let home = tempfile::tempdir().unwrap();
        signed_in_home(home.path());
        assert_eq!(store_owner_account(home.path()).as_deref(), Some("acct-alice"));
        for (case, change) in signed_out_homes() {
            let home = tempfile::tempdir().unwrap();
            signed_in_home(home.path());
            change(home.path());
            assert_eq!(store_owner_account(home.path()), None, "{case}");
        }
    }

    const PRIMARY: &str = "primary-id";

    fn known() -> Option<Node> {
        Some(Node { node: PRIMARY.to_string(), address: "192.0.2.10".to_string(), model_port: 8000, ..Node::default() })
    }

    /// Where `saved` leads on a machine that has the address 192.0.2.2 and follows `primary`, beside a
    /// node of the same cluster at 192.0.2.3.
    fn leads_to(saved: &str, primary: Option<&str>, known: Option<Node>) -> Option<String> {
        let follows = |at: &Node| (at.address == "192.0.2.3").then(|| PRIMARY.to_string());
        stands_for(saved, primary, || known, |at| at.address == "192.0.2.2", follows).map(|node| node.address)
    }

    #[cfg(unix)]
    #[test]
    fn a_home_reached_through_a_link_is_the_owners_and_a_second_one_is_not() {
        const CHILD: &str = "RAGON_TEST_LINKED_HOME";
        if let Some(dir) = std::env::var_os(CHILD).map(PathBuf::from) {
            // The shared socket is in `XDG_RUNTIME_DIR`, which this process was started with.
            let shared = dir.join("run/ragon/app-server.sock");
            assert_eq!(HostMachine::new(&dir.join("link"), &dir.join("user/.ragon")).candidate_app_server_sockets()[0], shared);
            assert_ne!(HostMachine::new(&dir.join("link"), &dir.join("user/other")).candidate_app_server_sockets()[0], shared);
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (home, link) = (dir.path().join("user"), dir.path().join("link"));
        std::fs::create_dir(&home).unwrap();
        std::os::unix::fs::symlink(&home, &link).unwrap();
        // Before the first start `.ragon` is not there, afterwards it is.
        for made in [false, true] {
            if made {
                std::fs::create_dir_all(home.join(".ragon/users/7")).unwrap();
            }
            assert!(is_owner_home(&home.join(".ragon"), &link), "made: {made}");
            assert!(is_owner_home(&link.join(".ragon"), &home), "made: {made}");
            assert!(!is_owner_home(&home.join(".ragon/users/7"), &link), "made: {made}");
            assert!(!is_owner_home(&home.join("other"), &link), "made: {made}");
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "host::tests::a_home_reached_through_a_link_is_the_owners_and_a_second_one_is_not"])
            .env(CHILD, dir.path())
            .env("XDG_RUNTIME_DIR", dir.path().join("run"))
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn a_saved_address_leads_where_the_launcher_goes_with_it() {
        let primary = Some("192.0.2.10".to_string());
        for own in ["http://127.0.0.1:8000", "http://localhost.:8000", "http://[::1]:8000", "http://192.0.2.2:8000"] {
            assert_eq!(leads_to(own, Some(PRIMARY), known()), primary, "{own}");
            assert_eq!(leads_to(own, None, known()), None, "{own}: it follows nobody");
            let nowhere = leads_to(own, Some(PRIMARY), None).unwrap();
            assert!(nowhere.ends_with(".invalid"), "{own}: {nowhere}");
        }
        for follower in [None, Some(PRIMARY)] {
            assert_eq!(leads_to("http://192.0.2.3:8000", follower, known()), primary, "another node's");
            assert_eq!(leads_to("http://192.0.2.50:8000", follower, known()), None, "any other");
        }
    }

    /// The pin of a paired Mac or Windows machine is damaged: what the locator then knows leads nowhere,
    /// or is the machine this client is signed in at.
    #[test]
    fn a_saved_loopback_beside_a_primary_that_cannot_be_told_is_not_used() {
        let nowhere = Node { address: "primary-not-known.invalid".to_string(), ..Node::default() };
        assert_eq!(leads_to("http://127.0.0.1:8000", Some(""), Some(nowhere.clone())), Some(nowhere.address));
        assert_eq!(leads_to("http://127.0.0.1:8000", Some(""), known()), Some("192.0.2.10".to_string()));
    }

    #[test]
    fn this_machines_addresses_are_told_from_others() {
        let at = |address: &str| Node { address: address.to_string(), model_port: 8000, ..Node::default() };
        assert!(is_this_machine(&at("localhost")) && is_this_machine(&at("127.0.0.1")));
        assert!(!is_this_machine(&at("192.0.2.50")) && !is_this_machine(&at("no-such-name.invalid")));
    }

    /// Tracker #1875.
    #[test]
    fn an_overlay_name_is_known_however_it_is_written_and_whether_it_is_remembered_or_not() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(dir.path().join(locator::NODE_FILE), r#"{"node": "x", "address": "192.0.2.7", "remote": "box.vpn.example"}"#).unwrap();
        let remembered = HostMachine::new(dir.path(), dir.path()).remembered();
        let known = |address: &str| asked_at(Question::Who, &format!("http://{address}:8000"), &[remembered.as_ref()], |_| false).is_none();
        for name in ["box.vpn.example", "Box.vpn.example.", "ragon-0123abcd-ef01.corp.example"] {
            assert!(known(name), "{name}");
        }
        assert!(!known("192.0.2.7") && !known("node.example."));
    }

    /// Tracker #2047: the model port is closed to the network, and the cluster's own address serves.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn a_model_server_behind_its_door_is_up() {
        let Ok(case) = std::env::var("RAGON_TEST_DOOR_CASE") else {
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/closed_model_port.py");
            for case in ["pool", "serves", "stopped", "another-server", "no-door"] {
                let mut run = std::process::Command::new("python3");
                run.arg(&fixture).arg(case).arg(std::env::current_exe().unwrap());
                let run = run.args(["--exact", "host::tests::a_model_server_behind_its_door_is_up", "--nocapture"]).output().unwrap();
                assert!(run.status.success(), "{case}: {}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
            }
            return;
        };
        let host = format!("http://[::ffff:127.0.0.1]:{}", std::env::var("RAGON_TEST_MODEL_PORT").unwrap());
        assert_eq!(model_answers(&host, 8000, &[], Path::new("no-node.json")), case == "serves" || case == "pool");
        // Tracker #2483: the pool is asked where the health answered, so that a run can start.
        let pool = if case == "pool" { SessionPool::Known(5) } else { SessionPool::Unanswered };
        assert_eq!(model_session_pool_for(&host, 8000, None, &[], Path::new("no-node.json")), pool);
    }

    /// Tracker #1898: every request of the scheduler itself to a model server or a node.
    #[test]
    fn what_the_scheduler_asks_by_itself_and_where() {
        let named = |remote: &str| Node { address: "192.0.2.7".to_string(), remote: remote.to_string(), ..Node::default() };
        // The model server's node, and the remembered one.
        let (used, remembered) = (named("used.vpn.example"), named("box.vpn.example"));
        let known = [Some(&used), None, Some(&remembered)];
        let asked = |question, host: &str| asked_at(question, host, &known, |_| false);

        for (host, who, health) in [
            // This machine itself.
            ("http://127.0.0.1:8000", &["https://127.0.0.1:8000/ragon/v1/info", "http://127.0.0.1:8000/ragon/v1/info"][..], "http://127.0.0.1:8000/health"),
            // The own network: by address, by name, over TLS (also with a certificate that the pin alone knows).
            ("http://192.0.2.7:8000", &["https://192.0.2.7:8000/ragon/v1/info", "http://192.0.2.7:8000/ragon/v1/info"], "http://192.0.2.7:8000/health"),
            ("http://[2001:db8::7]:8000/", &["https://[2001:db8::7]:8000/ragon/v1/info", "http://[2001:db8::7]:8000/ragon/v1/info"], "http://[2001:db8::7]:8000/health"),
            ("http://box.local.:8000", &["https://box.local.:8000/ragon/v1/info", "http://box.local.:8000/ragon/v1/info"], "http://box.local.:8000/health"),
            ("https://192.0.2.7:8000", &["https://192.0.2.7:8000/ragon/v1/info"], "https://192.0.2.7:8000/health"),
            // Elsewhere, below a path, with a password that nobody gets.
            ("https://user:password@models.example/team?a#b", &["https://models.example/team/ragon/v1/info"], "https://models.example/team/health"),
        ] {
            assert_eq!(asked(Question::Who, host).unwrap(), who, "{host}");
            assert_eq!(asked(Question::Health, host).unwrap(), [health], "{host}");
        }
        for host in ["ftp://192.0.2.7", "no address", ""] {
            assert_eq!((asked(Question::Who, host), asked(Question::Health, host)), (Some(Vec::new()), Some(Vec::new())), "{host}");
        }
        // The overlay, with a node known here and without one.
        for name in ["box.netbird.selfhosted", "ragon-0123abcd-ef01.corp.example", "box.vpn.example", "used.vpn.example"] {
            for host in [format!("http://{name}:8000"), format!("https://{name}:8000"), format!("https://user:password@{}.:8000/team/", name.to_uppercase())] {
                assert!(asked(Question::Who, &host).is_none() && asked(Question::Health, &host).is_none(), "{host}");
            }
        }
        for question in [Question::Who, Question::Health] {
            assert!(asked_at(question, "https://box.netbird.selfhosted:8000", &[], |_| false).is_none(), "{question:?}");
            assert!(asked_at(question, "http://box.vpn.example:8000", &[], |_| false).is_some(), "{question:?}: a name like any other here");
        }
    }

    #[test]
    fn a_host_is_saved_only_when_the_launcher_says_so() {
        let env = |pairs: &[(&str, &str)]| pairs.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect::<Vec<_>>();
        let (host, mark) = (("DREAMFERENCE_VLLM_HOST", "http://a:1"), locator::SAVED_HOST_ENV);
        let saved = |pairs: &[(&str, &str)]| ModelHost::given(&env(pairs)).map(|host| host.saved);
        assert_eq!(saved(&[host, (mark, "http://a:1")]), Some(true));
        assert_eq!(saved(&[host]), Some(false));
        assert_eq!(saved(&[host, (mark, "http://b:1")]), Some(false), "typed later");
        assert_eq!(saved(&[]), None);
    }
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

    #[test]
    fn an_engine_without_a_pool_is_told_from_a_ragon_serve_that_says_too_little() {
        let (ok, empty) = (health_pool(b"ok").unwrap(), health_pool(b"").unwrap());
        for (health, metrics, never) in [
            (empty, "", true),
            (empty, "vllm:num_requests_running 0", true),
            (ok, "sglang:num_running_reqs 0", true),
            (ok, "", false),
            (ok, "sglang:num_running_reqs 0\nragon:batch 4", false),
            (empty, "ragon:sessions x", false),
        ] {
            assert_eq!(reports_no_pool(health, metrics.as_bytes()), never, "{health:?} {metrics:?}");
        }
    }
}
