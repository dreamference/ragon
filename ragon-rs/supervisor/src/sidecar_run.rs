//! What `server run` needs to hold the sidecars ([`crate::fleet`]) on a real machine: the
//! processes (each in a Job Object of its own on Windows, src/process.rs), their health checks, the
//! port check with the owner's name, the machine's memory, the start and stop requests
//! (`server sidecar start|stop <id>`, a file in the state directory the loop picks up), and the
//! status files `server status` and the Admin page read (`sidecars.txt`, `sidecar-cards.json`).
//!
//! The Linux readers are here as well: the same code is meant to serve the Mac and Linux nodes later
//! (owner answers Q77, Q78), and they let the drills run on the build machines.

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::core::Probe;
use crate::fleet::{Fleet, Made, PortCheck, PortOwner};
use crate::probe::HttpProbe;
use crate::process::ChildEngine;
use crate::sidecar::{self, Bind, Descriptor, Folders, Health, Plan, Policy, Settings, Tier};

/// The status lines, one per sidecar (`server status` prints them after the engine's).
pub const STATUS_LINES: &str = "sidecars.txt";
/// The state file (interface page I2): what ragon web, the CLI and the Admin page read.
pub const STATE: &str = "sidecars-state.json";
/// A request file: `sidecar-start-<id>` or `sidecar-stop-<id>` in the state directory.
pub const REQUEST_PREFIX: &str = "sidecar-";

/// Up while the process runs: for a sidecar with no port.
pub struct Alive;

impl Probe for Alive {
    fn healthy(&mut self) -> bool {
        true
    }
}

/// A TCP connection to the port on loopback is accepted.
pub struct TcpProbe(pub u16);

impl Probe for TcpProbe {
    fn healthy(&mut self) -> bool {
        TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], self.0)), Duration::from_secs(2)).is_ok()
    }
}

/// A sidecar's process: [`ChildEngine`] with `RAGON_AIRGAPPED` read from the fleet's flag at each
/// start (interface page I2).
struct SidecarProcess {
    child: ChildEngine,
    base_env: Vec<(String, String)>,
    airgapped: Arc<AtomicBool>,
}

impl crate::core::Engine for SidecarProcess {
    fn start(&mut self) -> std::io::Result<u32> {
        let mut env = self.base_env.clone();
        env.push(("RAGON_AIRGAPPED".into(), if self.airgapped.load(Ordering::SeqCst) { "1" } else { "0" }.into()));
        self.child.env = env;
        self.child.start()
    }
    fn try_wait(&mut self) -> std::io::Result<Option<i32>> {
        self.child.try_wait()
    }
    fn kill(&mut self) -> std::io::Result<()> {
        self.child.kill()
    }
}

/// The variables every sidecar gets before its descriptor's own (interface page I2).
pub fn base_env(plan: &Plan) -> Vec<(String, String)> {
    let mut env = vec![
        ("RAGON_SIDECAR_ID".to_string(), plan.id.clone()),
        ("RAGON_NODE_DIR".to_string(), plan.node_dir.display().to_string()),
    ];
    env.extend(plan.env.iter().cloned());
    env
}

/// The process and health check of a plan; the process passes `airgapped` as `RAGON_AIRGAPPED`.
pub fn make(plan: &Plan, airgapped: &Arc<AtomicBool>) -> Made {
    let probe: Box<dyn Probe + Send> = match (&plan.health, plan.health_port()) {
        (Health::Http { path, .. }, Some(port)) => Box::new(HttpProbe {
            host: "127.0.0.1".into(),
            port,
            path: path.clone(),
            timeout: plan.health_timeout,
        }),
        (Health::Tcp { .. }, Some(port)) => Box::new(TcpProbe(port)),
        _ => Box::new(Alive),
    };
    if let Some(dir) = plan.log_path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match ChildEngine::new(plan.program.clone(), plan.args.clone(), Some(plan.log_path.clone())) {
        Ok(child) => (Box::new(SidecarProcess { child, base_env: base_env(plan), airgapped: airgapped.clone() }), probe),
        Err(e) => (Box::new(Unstartable(format!("cannot prepare {}: {e}", plan.id))), probe),
    }
}

/// A process that cannot be made (no Job Object): every start fails with the reason, so the
/// crash-loop rule stops it and the status line shows why.
struct Unstartable(String);

impl crate::core::Engine for Unstartable {
    fn start(&mut self) -> std::io::Result<u32> {
        Err(std::io::Error::other(self.0.clone()))
    }
    fn try_wait(&mut self) -> std::io::Result<Option<i32>> {
        Ok(Some(-1))
    }
    fn kill(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Whether the port can be listened on, and who holds it if not. A port in one of Windows'
/// excluded ranges (Hyper-V and others reserve some) fails with "access denied", not "in use":
/// that is named too.
pub fn check_port(port: u16, bind: Bind) -> Option<PortOwner> {
    let host = match bind {
        Bind::Loopback => [127, 0, 0, 1],
        Bind::Lan => [0, 0, 0, 0],
    };
    match TcpListener::bind(SocketAddr::from((host, port))) {
        Ok(_) => None,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            Some(PortOwner { pid: None, program: Some("the system (a reserved port range)".into()) })
        }
        Err(_) => Some(listener_of(port).unwrap_or(PortOwner { pid: None, program: None })),
    }
}

/// The process listening on a TCP port.
fn listener_of(port: u16) -> Option<PortOwner> {
    #[cfg(target_os = "linux")]
    {
        let mut inodes = Vec::new();
        for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
            if let Ok(text) = std::fs::read_to_string(table) {
                inodes.extend(listening_inodes(&text, port));
            }
        }
        let pid = inodes.iter().find_map(|inode| pid_of_socket(*inode))?;
        let program = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok().map(|s| s.trim().to_string());
        Some(PortOwner { pid: Some(pid), program })
    }
    #[cfg(not(target_os = "linux"))]
    {
        // Windows: GetExtendedTcpTable and the process's image name (bar row W9, next commit).
        let _ = port;
        None
    }
}

/// The socket inodes listening on `port` in a `/proc/net/tcp` table (state `0A`).
pub fn listening_inodes(table: &str, port: u16) -> Vec<u64> {
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let cols: Vec<&str> = line.split_whitespace().collect();
            let local = cols.get(1)?;
            let p = u16::from_str_radix(local.rsplit(':').next()?, 16).ok()?;
            (p == port && cols.get(3) == Some(&"0A")).then(|| cols.get(9)?.parse().ok()).flatten()
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn pid_of_socket(inode: u64) -> Option<u32> {
    let want = format!("socket:[{inode}]");
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Ok(fds) = std::fs::read_dir(entry.path().join("fd")) else { continue };
        if fds.flatten().any(|fd| std::fs::read_link(fd.path()).is_ok_and(|l| l.as_os_str() == want.as_str())) {
            return Some(pid);
        }
    }
    None
}

/// The machine's physical memory, for the tier.
pub fn physical_memory() -> Option<u64> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: a zeroed MEMORYSTATUSEX with its length set is what the call expects.
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 {
            return Some(status.ullTotalPhys);
        }
        None
    }
    #[cfg(not(windows))]
    meminfo_kib("MemTotal:").map(|kib| kib << 10)
}

#[cfg(not(windows))]
fn meminfo_kib(key: &str) -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    text.lines().find_map(|l| l.strip_prefix(key)?.trim().strip_suffix("kB")?.trim().parse().ok())
}

/// The fleet `server run` holds: the descriptors in `sidecars_dir` (the installed pieces) and the
/// processes the launcher's hooks hand over (`(name, command line)`, up while they run). A
/// descriptor that cannot be read is skipped with a line through `say`; the others still run.
pub fn build(state_dir: &Path, sidecars_dir: Option<&Path>, handed: Vec<(String, Vec<String>)>, say: &dyn Fn(&str)) -> Fleet {
    let data_root = state_dir.parent().map(Path::to_path_buf).unwrap_or_else(|| state_dir.to_path_buf());
    let install = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
    let folders = Folders { install, data_root: data_root.clone(), state: state_dir.to_path_buf() };
    let tier = physical_memory().map(Tier::of).unwrap_or(Tier::Large);
    let settings_path = data_root.join(sidecar::SETTINGS_FILE);
    let mut plans = Vec::new();
    let mut policy = None;
    if let Some(dir) = sidecars_dir {
        match sidecar::load(dir, &settings_path, tier, &folders) {
            Ok(loaded) => {
                for refused in &loaded.refused {
                    say(&format!("sidecar not started: {refused}"));
                }
                plans = loaded.plans;
            }
            Err(e) => say(&format!("no sidecars started: {e}")),
        }
        policy = std::fs::read_to_string(dir.join(sidecar::POLICY_FILE)).ok().and_then(|t| Policy::parse(&t, "policy").ok());
    }
    let policy = policy.unwrap_or_else(|| Policy {
        budget_small_mb: u64::MAX >> 21,
        budget_large_mb: u64::MAX >> 21,
        rules: Default::default(),
        default: sidecar::Rule {
            share_mb: 512,
            shed_rank: 5,
            start_small: sidecar::StartMode::Always,
            start_large: sidecar::StartMode::Always,
        },
    });
    // The handed-over processes keep the logs where they always were: the state directory.
    let handed_folders = Folders { install: PathBuf::new(), data_root: state_dir.to_path_buf(), state: state_dir.to_path_buf() };
    for (name, argv) in handed {
        if plans.iter().any(|p| p.id == name) {
            continue;
        }
        if let Some(mut plan) =
            Descriptor::process(&name, &argv).and_then(|d| d.plan(&policy, &Settings::default(), tier, &handed_folders).ok())
        {
            plan.log_path = state_dir.join(format!("{name}.log"));
            plans.push(plan);
        }
    }
    let check: PortCheck = Arc::new(check_port);
    let flag = Arc::new(AtomicBool::new(false));
    Fleet::new(plans, |plan| make(plan, &flag), check).with_airgap_flag(flag.clone())
}

/// The requests waiting in the state directory, oldest first, removed as they are read:
/// `(true, id)` to start, `(false, id)` to stop.
pub fn take_requests(state_dir: &Path) -> Vec<(bool, String)> {
    let Ok(entries) = std::fs::read_dir(state_dir) else { return Vec::new() };
    let mut found: Vec<(std::time::SystemTime, bool, String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            let rest = name.strip_prefix(REQUEST_PREFIX)?;
            let (start, id) = match rest.split_once('-')? {
                ("start", id) => (true, id),
                ("stop", id) => (false, id),
                _ => return None,
            };
            sidecar::id_ok(id).then(|| (e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), start, id.to_string(), e.path()))
        })
        .collect();
    found.sort();
    found
        .into_iter()
        .filter_map(|(_, start, id, path)| std::fs::remove_file(path).ok().map(|_| (start, id)))
        .collect()
}

/// `server sidecar <start|stop> <id> [--state-dir D]`: leaves the request for the running
/// supervisor, which picks it up within two seconds.
pub fn request_cli(args: &[String], default_state_dir: PathBuf) -> i32 {
    let usage = "usage: server sidecar <start|stop> <id> [--state-dir D]";
    let mut state_dir = default_state_dir;
    let mut words = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--state-dir" => match it.next() {
                Some(d) => state_dir = PathBuf::from(d),
                None => {
                    eprintln!("{usage}");
                    return 2;
                }
            },
            _ => words.push(a.as_str()),
        }
    }
    let (verb, id) = match words.as_slice() {
        [verb @ ("start" | "stop"), id] if sidecar::id_ok(id) => (*verb, *id),
        _ => {
            eprintln!("{usage}");
            return 2;
        }
    };
    let path = state_dir.join(format!("{REQUEST_PREFIX}{verb}-{id}"));
    match std::fs::write(&path, b"") {
        Ok(()) => {
            println!("{verb} request for {id} left for the node's supervisor");
            0
        }
        Err(e) => {
            eprintln!("cannot leave the request at {}: {e}", path.display());
            1
        }
    }
}

/// Writes the status lines and the cards when they changed; `last` holds what was written.
pub fn write_status(state_dir: &Path, fleet: &Fleet, now: Instant, last: &mut String) {
    let mut lines = fleet.status_lines(now).join("\n");
    if !lines.is_empty() {
        lines.push('\n');
    }
    if lines == *last {
        return;
    }
    let state = fleet.state(now).to_json_pretty();
    if write_replace(&state_dir.join(STATUS_LINES), &lines).is_ok() && write_replace(&state_dir.join(STATE), &state).is_ok() {
        *last = lines;
    }
}

fn write_replace(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listening_socket_is_found_in_the_proc_table_by_port_and_state() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
           0: 0100007F:22B8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4711 1\n\
           1: 0100007F:22B8 0100007F:9C40 01 00000000:00000000 00:00000000 00000000  1000        0 4712 1\n\
           2: 00000000:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4713 1\n";
        assert_eq!(listening_inodes(table, 8888), [4711]);
        assert_eq!(listening_inodes(table, 8080), [4713]);
        assert!(listening_inodes(table, 22).is_empty());
    }

    #[test]
    fn a_port_in_use_names_its_program_and_a_free_one_is_free() {
        let held = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = held.local_addr().unwrap().port();
        let owner = check_port(port, Bind::Loopback).expect("taken");
        if cfg!(target_os = "linux") {
            assert_eq!(owner.pid, Some(std::process::id()));
            assert!(owner.program.is_some());
        }
        drop(held);
        assert_eq!(check_port(port, Bind::Loopback), None);
    }

    #[test]
    fn requests_are_taken_once_and_bad_names_are_left_alone() {
        let dir = std::env::temp_dir().join(format!("sidecar-req-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(request_cli(&["start".into(), "voice".into(), "--state-dir".into(), dir.display().to_string()], PathBuf::new()), 0);
        assert_eq!(request_cli(&["start".into(), "../x".into()], dir.clone()), 2);
        std::fs::write(dir.join("sidecar-start-Bad"), b"").unwrap();
        assert_eq!(take_requests(&dir), [(true, "voice".to_string())]);
        assert!(take_requests(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn handed_over_processes_run_beside_the_descriptors_and_log_to_the_state_directory() {
        let dir = std::env::temp_dir().join(format!("sidecar-build-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = dir.join("node");
        std::fs::create_dir_all(&state).unwrap();
        let fleet = build(&state, None, vec![("night".into(), vec!["ragon".into(), "night".into()])], &|_| {});
        let night = fleet.member("night").unwrap();
        assert_eq!(night.plan.log_path, state.join("night.log"));
        assert_eq!(night.plan.health, Health::Process);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
