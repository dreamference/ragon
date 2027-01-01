//! What `server run` needs to hold the sidecars ([`crate::fleet`]) on a real machine: the
//! processes (each in a Job Object of its own on Windows, src/process.rs), their health checks, the
//! port check with the owner's name, the machine's memory, the start and stop requests
//! (`server sidecar start|stop <id>`, a file in the state directory the loop picks up), and the
//! status files `server status` and the Admin page read (`sidecars.txt`, `sidecar-cards.json`).
//!
//! The Linux readers are here as well: the same code is meant to serve the Mac and Linux nodes later
//! (owner answers Q77, Q78), and they let the drills run on the build machines.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::beside_state::Reach;
use crate::core::Probe;
use crate::fleet::{Fleet, Made, PortCheck, PortOwner};
use crate::probe::HttpProbe;
use crate::process::ChildEngine;
use crate::sidecar::{self, Bind, Descriptor, Folders, Health, Network, Plan, Policy, Settings, Tier};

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
    log: crate::sidecar_log::Shared,
    /// The descriptor's `stop_grace_s`: how long an orderly end may take before the kill.
    grace: Duration,
    /// When the running process was asked to end, if it was.
    asked_at: Option<Instant>,
    /// The plan's arguments as loaded: `{gpu_device}` is resolved from `gpu` at each start.
    args: Vec<String>,
    /// The fleet's placement for the next start (a plan with a GPU reserve): granted or not.
    gpu: Option<bool>,
    /// The LAN browse this sidecar is handed at each start ([`sidecar::BROWSED`]), if any.
    found: Option<Found>,
}

/// A LAN browse for one service type, asked by the supervisor before each start of the sidecar
/// that is handed it ([`sidecar::BROWSED`]); the node's hooks give it
/// ([`crate::cli::NodeHooks::browser`]). `None`: no browse is needed (the forge keeps its role), so
/// no `--found`. `Some(Err)`: no answer to trust (a Public network, the category unread, no mDNS
/// responder): the start waits, refused with the reason and tried again, as for a taken port; a
/// browse that did not run must never read as "the LAN has none". `Some(Ok)`: every record seen in
/// the whole window, each as its `name` and its TXT entries, passed on as they came.
pub type Browse = Arc<dyn Fn(&str) -> BrowseAnswer + Send + Sync>;
/// What a [`Browse`] answers.
pub type BrowseAnswer = Option<Result<Vec<Vec<(String, String)>>, String>>;

/// The answer file of a browse: `<state>\<id>-found.json`.
pub fn found_file(state_dir: &Path, id: &str) -> PathBuf {
    state_dir.join(format!("{id}-found.json"))
}

/// A sidecar's browse and the file it is written to.
pub struct Found {
    pub service: &'static str,
    pub file: PathBuf,
    pub browse: Browse,
}

impl Found {
    /// Browses and writes the answer, as a JSON list of objects with string values; `Ok(true)` when
    /// a fresh answer is in the file. The file of an earlier start is removed first, so an answer is
    /// never handed over twice and a failed browse leaves none behind.
    pub fn hand_over(&self) -> Result<bool, String> {
        match std::fs::remove_file(&self.file) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{} (an earlier answer) cannot be removed: {e}", self.file.display())),
        }
        let entries = match (self.browse)(self.service) {
            None => return Ok(false),
            Some(Err(why)) => return Err(why),
            Some(Ok(entries)) => entries,
        };
        let list = crate::json::Value::Array(
            entries
                .into_iter()
                .map(|entry| crate::json::Value::Object(entry.into_iter().map(|(k, v)| (k, crate::json::Value::String(v))).collect()))
                .collect(),
        );
        // Written whole beside it, then renamed: the sidecar never reads half an answer.
        let partial = self.file.with_extension("json.partial");
        std::fs::write(&partial, list.to_json())
            .and_then(|()| std::fs::rename(&partial, &self.file))
            .map_err(|e| format!("{}: {e}", self.file.display()))?;
        Ok(true)
    }
}

impl crate::core::Engine for SidecarProcess {
    fn start(&mut self) -> std::io::Result<u32> {
        let mut env = self.base_env.clone();
        env.push(("RAGON_AIRGAPPED".into(), if self.airgapped.load(Ordering::SeqCst) { "1" } else { "0" }.into()));
        if let Some(granted) = self.gpu {
            env.push(("RAGON_SIDECAR_GPU".into(), if granted { "granted" } else { "denied" }.into()));
        }
        // A plan without a GPU reserve has no `{gpu_device}` (refused at load).
        let granted = self.gpu.unwrap_or(true);
        let mut args: Vec<String> = self.args.iter().map(|a| crate::sidecar::place_gpu(a, granted)).collect();
        if let Some(found) = &self.found {
            match found.hand_over() {
                Ok(true) => args.extend([crate::sidecar::FOUND_FLAG.to_string(), found.file.display().to_string()]),
                Ok(false) => {}
                // Not started without it: the fleet holds the start, shows why and tries again
                // (crate::fleet::PORT_RECHECK), never counting it as a crash.
                Err(why) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::WouldBlock,
                        format!("no {} browse to hand over: {why}", found.service),
                    ));
                }
            }
        }
        // Placed in a value of the environment as in an argument (the descriptor page names both).
        let env = env.into_iter().map(|(k, v)| (k, crate::sidecar::place_gpu(&v, granted))).collect();
        self.child.args = args;
        self.child.env = env;
        self.asked_at = None;
        let pid = self.child.start()?;
        // Two threads copy stdout and stderr into the rotated log; they end with the process.
        if let Some((out, err)) = self.child.take_output() {
            crate::sidecar_log::pump(out, self.log.clone());
            crate::sidecar_log::pump(err, self.log.clone());
        }
        Ok(pid)
    }
    fn try_wait(&mut self) -> std::io::Result<Option<i32>> {
        self.child.try_wait()
    }
    /// A stop is orderly first: the process is asked to end (unless `ask_to_end` already
    /// did) and gets the rest of its grace to exit by itself; then it, and whatever it left, is killed.
    fn kill(&mut self) -> std::io::Result<()> {
        crate::core::Engine::ask_to_end(self);
        if let Some(asked) = self.asked_at.take() {
            while asked.elapsed() < self.grace {
                if self.child.try_wait()?.is_some() {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        self.child.kill()
    }
    fn ask_to_end(&mut self) {
        if self.asked_at.is_none() && !self.grace.is_zero() && self.child.ask_to_end() {
            self.asked_at = Some(Instant::now());
        }
    }
    fn place(&mut self, gpu: bool) {
        self.gpu = Some(gpu);
    }
}

/// The variables every sidecar gets before its descriptor's own (interface page I2).
pub fn base_env(plan: &Plan) -> Vec<(String, String)> {
    let mut env = vec![
        ("RAGON_SIDECAR_ID".to_string(), plan.id.clone()),
        ("RAGON_NODE_DIR".to_string(), plan.node_dir.display().to_string()),
        (sidecar::STATE_DIR_VAR.to_string(), plan.state_dir.display().to_string()),
        // On demand, the sidecar may end itself when idle (exit 0); always, it keeps running.
        ("RAGON_SIDECAR_START_MODE".to_string(), plan.start.key().to_string()),
    ];
    env.extend(crate::node_home::for_parts().into_iter().map(|(name, dir)| (name.to_string(), dir.display().to_string())));
    env.extend(plan.env.iter().cloned());
    env
}

/// The process and health check of a plan; the process passes `airgapped` as `RAGON_AIRGAPPED`.
pub fn make(plan: &Plan, airgapped: &Arc<AtomicBool>) -> Made {
    make_browsing(plan, airgapped, None)
}

/// [`make`], with the node's browse and the state directory its answers are written to: a plan
/// that is handed a browse ([`Plan::browses`]) asks it before each start.
pub fn make_browsing(plan: &Plan, airgapped: &Arc<AtomicBool>, browsing: Option<(&Browse, &Path)>) -> Made {
    make_with_level(plan, airgapped, browsing, None)
}

fn make_with_level(plan: &Plan, airgapped: &Arc<AtomicBool>, browsing: Option<(&Browse, &Path)>, _level: Option<&crate::cli::AirgapReader>) -> Made {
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
    // The commands of a Night Shift task never run as the account that holds the node's keys.
    #[cfg(windows)]
    if plan.id == "night" {
        let process = crate::night_service::process(&plan.args, airgapped.clone(), _level.cloned());
        return (process.unwrap_or_else(|| Box::new(Unstartable("the launcher named no model server".into()))), probe);
    }
    let dir = plan.log_path.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = plan.log_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| plan.id.clone());
    let log = Arc::new(std::sync::Mutex::new(crate::sidecar_log::Log::new(&dir, &stem).without_content(crate::telemetry::on())));
    match ChildEngine::new(plan.program.clone(), plan.args.clone(), None) {
        Ok(mut child) => {
            child.capture = true;
            child.reap_tree = true;
            let process = SidecarProcess {
                child,
                base_env: base_env(plan),
                airgapped: airgapped.clone(),
                log,
                grace: plan.stop_grace,
                asked_at: None,
                args: plan.args.clone(),
                gpu: None,
                found: plan.browses().zip(browsing).map(|(service, (browse, state_dir))| Found {
                    service,
                    file: found_file(state_dir, &plan.id),
                    browse: browse.clone(),
                }),
            };
            (Box::new(process), probe)
        }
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
    #[cfg(windows)]
    {
        let pid = win::listener_pid(port)?;
        Some(PortOwner { pid: Some(pid), program: win::image_name(pid) })
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = port;
        None
    }
}

/// A sidecar's memory: its process and every process under it (a launcher script and its JVM,
/// a server and its workers), each counted as [`process_memory`] counts it. None when the sidecar's
/// own process cannot be read.
pub fn memory_of(pid: u32) -> Option<u64> {
    let own = process_memory(pid)?;
    #[cfg(windows)]
    let child_of = |child: u32, parent: u32| win::started_after(child, parent);
    // Linux gives an orphan to init (or a subreaper), so a parent pid is never a reused number.
    #[cfg(not(windows))]
    let child_of = |_: u32, _: u32| true;
    let rest: u64 = tree(pid, &process_parents(), child_of).into_iter().skip(1).filter_map(process_memory).sum();
    Some(own + rest)
}

/// `root` and its descendants in `parents` (`(pid, parent pid)` rows), root first. `child_of(c, p)`
/// confirms an edge: Windows keeps a dead parent's pid in its orphans, and that number may now be
/// another process's.
pub fn tree(root: u32, parents: &[(u32, u32)], child_of: impl Fn(u32, u32) -> bool) -> Vec<u32> {
    let mut out = vec![root];
    let mut i = 0;
    while i < out.len() {
        let parent = out[i];
        for &(pid, ppid) in parents {
            // pid 0 is no parent; a pid seen already (a reused number) is not followed twice.
            if ppid == parent && pid != 0 && !out.contains(&pid) && child_of(pid, parent) {
                out.push(pid);
            }
        }
        i += 1;
    }
    out
}

/// Every process's `(pid, parent pid)`.
pub fn process_parents() -> Vec<(u32, u32)> {
    #[cfg(windows)]
    {
        win::parents()
    }
    #[cfg(target_os = "linux")]
    {
        let Ok(dir) = std::fs::read_dir("/proc") else { return Vec::new() };
        dir.flatten()
            .filter_map(|e| {
                let pid: u32 = e.file_name().to_str()?.parse().ok()?;
                let stat = std::fs::read_to_string(e.path().join("stat")).ok()?;
                Some((pid, stat_parent(&stat)?))
            })
            .collect()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    Vec::new()
}

/// The parent pid of a `/proc/<pid>/stat` line (the field after the state, after the name's `)`).
pub fn stat_parent(stat: &str) -> Option<u32> {
    stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
}

/// One process's memory: its private commit on Windows (what it holds of the machine's memory,
/// paged or not), its resident set on Linux.
pub fn process_memory(pid: u32) -> Option<u64> {
    #[cfg(windows)]
    {
        win::private_bytes(pid)
    }
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        text.lines().find_map(|l| l.strip_prefix("VmRSS:")?.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()).map(|kib| kib << 10)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = pid;
        None
    }
}

/// The machine's available memory, for the shed rule.
pub fn available_memory() -> Option<u64> {
    #[cfg(windows)]
    {
        crate::host_watch::available_memory()
    }
    #[cfg(not(windows))]
    meminfo_kib("MemAvailable:").map(|kib| kib << 10)
}

/// The rows of `GetExtendedTcpTable` for listeners: `(local port in network order, owning pid)`.
pub fn listener_on(rows: &[(u32, u32)], port: u16) -> Option<u32> {
    rows.iter().find(|(p, _)| u16::from_be((*p & 0xffff) as u16) == port).map(|(_, pid)| *pid)
}

#[cfg(windows)]
pub use win::account_sid;

#[cfg(windows)]
pub(crate) mod win {
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE, FILETIME};
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, GetProcessTimes, QueryFullProcessImageNameW};

    const AF_INET: u32 = 2;
    const AF_INET6: u32 = 23;

    /// The listener table of one address family as `(dwLocalPort, dwOwningPid)` rows.
    fn rows(family: u32) -> Vec<(u32, u32)> {
        let mut size = 0u32;
        // SAFETY: a null buffer asks for the size.
        unsafe { GetExtendedTcpTable(std::ptr::null_mut(), &mut size, FALSE, family, TCP_TABLE_OWNER_PID_LISTENER, 0) };
        for _ in 0..3 {
            let mut buf = vec![0u64; (size as usize).div_ceil(8) + 1];
            let mut len = (buf.len() * 8) as u32;
            // SAFETY: `buf` is `len` bytes, 8-aligned; the table starts with its row count.
            let err = unsafe { GetExtendedTcpTable(buf.as_mut_ptr().cast(), &mut len, FALSE, family, TCP_TABLE_OWNER_PID_LISTENER, 0) };
            if err == 122 {
                // ERROR_INSUFFICIENT_BUFFER: the table grew between the calls.
                size = len;
                continue;
            }
            if err != 0 {
                return Vec::new();
            }
            let base = buf.as_ptr().cast::<u8>();
            // SAFETY: the call filled a MIB_TCPTABLE_OWNER_PID / MIB_TCP6TABLE_OWNER_PID: a u32 count,
            // then the rows at the row type's alignment (4).
            unsafe {
                let count = *base.cast::<u32>() as usize;
                let first = base.add(4);
                return (0..count)
                    .map(|i| {
                        if family == AF_INET {
                            let row = &*first.cast::<MIB_TCPROW_OWNER_PID>().add(i);
                            (row.dwLocalPort, row.dwOwningPid)
                        } else {
                            let row = &*first.cast::<MIB_TCP6ROW_OWNER_PID>().add(i);
                            (row.dwLocalPort, row.dwOwningPid)
                        }
                    })
                    .collect();
            }
        }
        Vec::new()
    }

    pub fn listener_pid(port: u16) -> Option<u32> {
        super::listener_on(&rows(AF_INET), port).or_else(|| super::listener_on(&rows(AF_INET6), port))
    }

    /// `name.exe` of a process; `System` for pid 4, which no handle opens.
    pub fn image_name(pid: u32) -> Option<String> {
        if pid == 4 {
            return Some("System".into());
        }
        // SAFETY: plain calls on a handle we close.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
            if handle == 0 {
                return None;
            }
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len);
            CloseHandle(handle);
            if ok == 0 {
                return None;
            }
            let path = String::from_utf16_lossy(&buf[..len as usize]);
            path.rsplit('\\').next().map(str::to_string)
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// A SID as `S-1-...`.
    unsafe fn sid_string(sid: windows_sys::Win32::Foundation::PSID) -> Option<String> {
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: a valid SID in; the string out is freed with LocalFree.
        unsafe {
            if ConvertSidToStringSidW(sid, &mut text) == 0 || text.is_null() {
                return None;
            }
            let len = (0..).take_while(|&i| *text.add(i) != 0).count();
            let out = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
            Some(out)
        }
    }

    /// The SID of an account name (`NT SERVICE\ragon-node`).
    pub fn account_sid(account: &str) -> Result<String, String> {
        use windows_sys::Win32::Security::{LookupAccountNameW, SID_NAME_USE};
        let name = wide(account);
        let mut sid = vec![0u8; 256];
        let mut sid_len = sid.len() as u32;
        let mut domain = vec![0u16; 256];
        let mut domain_len = domain.len() as u32;
        let mut kind: SID_NAME_USE = 0;
        // SAFETY: sized buffers with their sizes.
        unsafe {
            if LookupAccountNameW(std::ptr::null(), name.as_ptr(), sid.as_mut_ptr().cast(), &mut sid_len, domain.as_mut_ptr(), &mut domain_len, &mut kind) == 0 {
                return Err(format!("{account}: {}", std::io::Error::last_os_error()));
            }
            sid_string(sid.as_mut_ptr().cast()).ok_or_else(|| format!("{account}: its SID cannot be read"))
        }
    }

    /// Whether the DACL of `sd` is cut off from the folder above. Not known is an error: "no" would have
    /// the caller take entries of the place's own for inherited ones.
    ///
    /// # Safety
    /// `sd` points to a security descriptor, or to as many bytes as one has.
    pub(super) unsafe fn is_cut_off(sd: windows_sys::Win32::Security::PSECURITY_DESCRIPTOR) -> Result<bool, String> {
        use windows_sys::Win32::Security::{GetSecurityDescriptorControl, SE_DACL_PROTECTED};
        let (mut control, mut revision) = (0u16, 0u32);
        // SAFETY: the caller's descriptor and two out-parameters.
        if unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) } == 0 {
            return Err(format!("whether it inherits its access list cannot be read: {}", std::io::Error::last_os_error()));
        }
        Ok(control & SE_DACL_PROTECTED != 0)
    }

    /// Each entry of a DACL: its type, flags, SID string and access mask. Fails closed: an entry that
    /// cannot be enumerated or whose SID cannot be read is an error, never skipped; one of another
    /// type than allowed (0) or denied (1) is told by its type, and the rules refuse it.
    unsafe fn aces_of(acl: *const windows_sys::Win32::Security::ACL) -> Result<Vec<crate::kept_rights::Entry>, String> {
        use windows_sys::Win32::Security::{ACCESS_ALLOWED_ACE, ACE_HEADER, ACL_SIZE_INFORMATION, AclSizeInformation, GetAce, GetAclInformation};
        if acl.is_null() {
            return Err("no DACL (everyone admitted)".into());
        }
        // SAFETY: the caller's ACL is valid; entries are read inside it, by their headers' types.
        unsafe {
            let mut info: ACL_SIZE_INFORMATION = std::mem::zeroed();
            if GetAclInformation(acl, (&mut info as *mut ACL_SIZE_INFORMATION).cast(), std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32, AclSizeInformation) == 0 {
                return Err(format!("its DACL cannot be read: {}", std::io::Error::last_os_error()));
            }
            let mut aces = Vec::new();
            for i in 0..info.AceCount {
                let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
                if GetAce(acl, i, &mut ace) == 0 || ace.is_null() {
                    return Err(format!("entry {i} of its DACL cannot be read"));
                }
                let header = &*(ace as *const ACE_HEADER);
                // Allowed (0) and denied (1) entries share the layout: the SID starts at SidStart.
                let (sid, mask) = if header.AceType <= 1 {
                    let entry = &*(ace as *const ACCESS_ALLOWED_ACE);
                    let sid = sid_string((&entry.SidStart as *const u32).cast_mut().cast())
                        .ok_or_else(|| format!("the SID of entry {i} of its DACL cannot be read"))?;
                    (sid, entry.Mask)
                } else {
                    (String::new(), 0)
                };
                aces.push(crate::kept_rights::Entry { kind: header.AceType, flags: header.AceFlags, sid, mask });
            }
            Ok(aces)
        }
    }

    /// Lets this process, an administrator's, open for reading what admits no administrator (the
    /// service's own pin and keys admit the service alone, src/private_file.rs) and make a copy that
    /// belongs to the same account. Without the rights to it nothing changes, and what needs them
    /// says so.
    pub fn enable_backup() {
        use windows_sys::Win32::Security::{
            AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES,
        };
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
        // SAFETY: a sized structure and a NUL-terminated name; the token is closed.
        unsafe {
            let mut token = 0;
            if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut token) == 0 {
                return;
            }
            for right in ["SeBackupPrivilege", "SeRestorePrivilege"] {
                let mut luid = std::mem::zeroed();
                if LookupPrivilegeValueW(std::ptr::null(), wide(right).as_ptr(), &mut luid) != 0 {
                    let wanted = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
                    AdjustTokenPrivileges(token, FALSE, &wanted, 0, std::ptr::null_mut(), std::ptr::null_mut());
                }
            }
            CloseHandle(token);
        }
    }

    /// Who owns a file or folder, its DACL's entries as [`aces_of`] gives them, which file it is and
    /// what is in it, all through one handle; of a link, the link's own.
    pub fn access(path: &std::path::Path) -> Result<super::Access, String> {
        access_beside(
            path,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            true,
        )
        .map(|(access, _)| access)
    }

    /// [`access`] without what is in it.
    pub fn rights(path: &std::path::Path) -> Result<super::Access, String> {
        listed(path).map(|(access, _)| access)
    }

    /// [`rights`], and its access list as it is.
    pub fn listed(path: &std::path::Path) -> Result<(super::Access, List), String> {
        access_beside(
            path,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            false,
        )
    }

    /// [`access`], refused while any handle to it may write or delete: the access list was asked
    /// when that one was opened, and is not asked again.
    pub fn access_alone(path: &std::path::Path) -> Result<super::Access, String> {
        access_beside(path, FILE_SHARE_READ, true).map(|(access, _)| access)
    }

    /// Refuses a file or folder that another program has open so that it could still change or delete it,
    /// and with `readers` one that a program has open to read: the access list was asked when it opened
    /// it, and is not asked again. Windows refuses to open something for reading beside a handle whose
    /// rights the new one does not agree to share. A handle that may only change the access list or the
    /// owner is no such one, and shows here as little as anywhere. For two seconds it asks again: a virus
    /// scanner is gone in a moment.
    pub fn nobody_has_open(path: &std::path::Path, readers: bool) -> Result<(), String> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_DATA};
        const ERROR_SHARING_VIOLATION: i32 = 32;
        let mut tries = 10;
        loop {
            // The right to the data has to be asked for: an open for the access list alone meets nobody.
            let opened = std::fs::OpenOptions::new()
                .access_mode(FILE_READ_DATA)
                .share_mode(if readers { 0 } else { FILE_SHARE_READ })
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path);
            let why = match opened {
                Ok(_) => return Ok(()),
                Err(why) => why,
            };
            if why.raw_os_error() != Some(ERROR_SHARING_VIOLATION) {
                return Err(format!("{}: whether another program has it open cannot be asked: {why}", path.display()));
            }
            if tries == 0 {
                let still = if readers { "read, change or delete it" } else { "change or delete it" };
                return Err(format!(
                    "{}: another program has it open and could still {still}, whatever its access list says. Close that program, or restart the computer, then install or update again",
                    path.display()
                ));
            }
            tries -= 1;
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }

    use crate::kept_rights::List;

    /// [`access`] beside such other handles as `share` admits.
    fn access_beside(
        path: &std::path::Path,
        share: u32,
        read: bool,
    ) -> Result<(super::Access, List), String> {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{LocalFree, PSID};
        use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
        use windows_sys::Win32::Security::{
            ACL, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        };
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_DATA,
            GetFileInformationByHandle, READ_CONTROL,
        };
        const ERROR_SHARING_VIOLATION: i32 = 32;
        let told = |why: String| format!("{}: it or its access list cannot be read: {why}", path.display());
        let file = std::fs::OpenOptions::new()
            .access_mode(READ_CONTROL | if read { FILE_READ_DATA } else { 0 })
            .share_mode(share)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|e| match e.raw_os_error() {
                Some(ERROR_SHARING_VIOLATION) => format!(
                    "{}: another program has it open and could still change or delete it, so it does not say which primary this node follows. Close that program, or restart the computer, then install again",
                    path.display()
                ),
                _ => told(e.to_string()),
            })?;
        let mut sid: PSID = std::ptr::null_mut();
        let mut acl: *mut ACL = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: an open handle; out-pointers filled by the calls; the SID and the ACL lie in the
        // descriptor, which is freed with LocalFree after both were read.
        unsafe {
            let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
            if GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) == 0 {
                return Err(told(std::io::Error::last_os_error().to_string()));
            }
            let code = GetSecurityInfo(
                file.as_raw_handle() as _,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut sid,
                std::ptr::null_mut(),
                &mut acl,
                std::ptr::null_mut(),
                &mut sd,
            );
            if code != 0 {
                return Err(told(std::io::Error::from_raw_os_error(code as i32).to_string()));
            }
            let owner = if sid.is_null() { None } else { sid_string(sid) };
            let protected = is_cut_off(sd);
            let entries = aces_of(acl);
            LocalFree(sd.cast());
            let protected = protected.map_err(told)?;
            let entries = entries.map_err(told)?;
            let folder = info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
            let access = super::Access {
                owner: owner.ok_or_else(|| told("no owner".into()))?,
                aces: entries.iter().map(|e| (e.kind, e.sid.clone(), e.mask)).collect(),
                file: (info.dwVolumeSerialNumber.into(), u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow)),
                content: if folder || !read { None } else { Some(super::content_of(&file).map_err(|e| told(e.to_string()))?) },
            };
            Ok((access, List { protected, entries }))
        }
    }

    /// Sets the access list of a file or folder to the one that `sddl` spells, and of nothing below it;
    /// of a link, the link's own.
    pub fn set_list(path: &std::path::Path, sddl: &str) -> Result<(), String> {
        set(path, sddl, false)
    }

    /// [`set_list`], and whose it is in the same step.
    pub fn set_owner_and_list(path: &std::path::Path, owner: &str, sddl: &str) -> Result<(), String> {
        set(path, &format!("O:{owner}{sddl}"), true)
    }

    fn set(path: &std::path::Path, sddl: &str, owner: bool) -> Result<(), String> {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, SetKernelObjectSecurity};
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, READ_CONTROL, WRITE_DAC, WRITE_OWNER};
        let told = |e: std::io::Error| format!("{}: its access list cannot be set: {e}", path.display());
        let (rights, what) = if owner { (WRITE_OWNER, DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION) } else { (0, DACL_SECURITY_INFORMATION) };
        let place = std::fs::OpenOptions::new()
            .access_mode(READ_CONTROL | WRITE_DAC | rights)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(told)?;
        let text = wide(sddl);
        let mut sd = std::ptr::null_mut();
        // SAFETY: a NUL-terminated string and an open handle; the descriptor is freed after its one use.
        unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(text.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) == 0 {
                return Err(told(std::io::Error::last_os_error()));
            }
            let set = if SetKernelObjectSecurity(place.as_raw_handle() as _, what, sd) == 0 {
                Err(told(std::io::Error::last_os_error()))
            } else {
                Ok(())
            };
            LocalFree(sd.cast());
            set
        }
    }

    /// Whether the account `sid` is itself named in this computer's Administrators group. One that is in
    /// it only through another group is not found: whoever asks refuses that one.
    pub fn is_administrator(sid: &str) -> Result<bool, String> {
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::NetworkManagement::NetManagement::{LOCALGROUP_MEMBERS_INFO_0, NetApiBufferFree, NetLocalGroupGetMembers};
        use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
        use windows_sys::Win32::Security::{LookupAccountSidW, SID_NAME_USE};
        const MAX_PREFERRED_LENGTH: u32 = u32::MAX;
        let failed = |e: std::io::Error| format!("the Administrators of this computer cannot be read: {e}");
        let (mut name, mut domain) = (vec![0u16; 256], vec![0u16; 256]);
        let (mut name_len, mut domain_len) = (name.len() as u32, domain.len() as u32);
        let mut kind: SID_NAME_USE = 0;
        let mut group = std::ptr::null_mut();
        // SAFETY: NUL-terminated strings and sized buffers; the SID and the list are freed after use, and
        // the list holds `read` entries whose SIDs lie in it.
        unsafe {
            if ConvertStringSidToSidW(wide(super::SID_ADMINISTRATORS).as_ptr(), &mut group) == 0 {
                return Err(failed(std::io::Error::last_os_error()));
            }
            // The group's name is another one in another language.
            let found = LookupAccountSidW(std::ptr::null(), group, name.as_mut_ptr(), &mut name_len, domain.as_mut_ptr(), &mut domain_len, &mut kind);
            let why = std::io::Error::last_os_error();
            LocalFree(group.cast());
            if found == 0 {
                return Err(failed(why));
            }
            let mut list: *mut u8 = std::ptr::null_mut();
            let (mut read, mut total) = (0u32, 0u32);
            let code = NetLocalGroupGetMembers(std::ptr::null(), name.as_ptr(), 0, &mut list, MAX_PREFERRED_LENGTH, &mut read, &mut total, std::ptr::null_mut());
            if code != 0 || list.is_null() {
                return Err(failed(std::io::Error::from_raw_os_error(code as i32)));
            }
            let members = std::slice::from_raw_parts(list.cast::<LOCALGROUP_MEMBERS_INFO_0>(), read as usize);
            let named = members.iter().any(|member| sid_string(member.lgrmi0_sid).as_deref() == Some(sid));
            NetApiBufferFree(list.cast());
            Ok(named)
        }
    }

    /// Every process's `(pid, parent pid)` from a process snapshot.
    pub fn parents() -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        // SAFETY: a sized entry struct filled by the snapshot calls; the snapshot is closed.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == -1 || snap == 0 {
                return out;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snap, &mut entry) != 0;
            while more {
                out.push((entry.th32ProcessID, entry.th32ParentProcessID));
                more = Process32NextW(snap, &mut entry) != 0;
            }
            CloseHandle(snap);
        }
        out
    }

    /// Whether `child` started after `parent` (so it can be `parent`'s child and not an orphan of
    /// an earlier process with the same number); unknown times count as not.
    pub fn started_after(child: u32, parent: u32) -> bool {
        matches!((created(child), created(parent)), (Some(c), Some(p)) if c >= p)
    }

    fn created(pid: u32) -> Option<u64> {
        // SAFETY: four FILETIME out-parameters; the handle is closed.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
            if handle == 0 {
                return None;
            }
            let mut times: [FILETIME; 4] = std::mem::zeroed();
            let [a, b, c, d] = &mut times;
            let ok = GetProcessTimes(handle, a, b, c, d);
            CloseHandle(handle);
            (ok != 0).then(|| (u64::from(times[0].dwHighDateTime) << 32) | u64::from(times[0].dwLowDateTime))
        }
    }

    pub fn private_bytes(pid: u32) -> Option<u64> {
        // SAFETY: a zeroed counters struct with its size; the handle is closed.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
            if handle == 0 {
                return None;
            }
            let mut counters: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
            let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
            counters.cb = size;
            let ok = K32GetProcessMemoryInfo(handle, (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(), size);
            CloseHandle(handle);
            (ok != 0).then_some(counters.PrivateUsage as u64)
        }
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

/// The ports a node record carries from its sidecars (the Linux record's keys: `web`, `search`,
/// and the forge's own record's HTTP and SSH ports).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecordPorts {
    pub web: Option<u16>,
    pub search: Option<u16>,
    pub forge: Option<u16>,
    pub forge_ssh: Option<u16>,
}

/// [`RecordPorts`] from [`Fleet::advertised`]; a key the record does not know is left out.
pub fn record_ports(advertised: &[(String, u16)]) -> RecordPorts {
    let find = |key: &str| advertised.iter().find(|(k, _)| k == key).map(|(_, p)| *p);
    RecordPorts { web: find("web"), search: find("search"), forge: find("forge"), forge_ssh: find("forge-ssh") }
}

/// The installed descriptors' folder: `--sidecars-dir`, or `sidecars` beside the running program
/// when it holds a `policy.json` (what the installer lays down), or none.
pub fn sidecars_dir(given: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = given {
        return Some(dir.to_path_buf());
    }
    let beside = std::env::current_exe().ok()?.parent()?.join("sidecars");
    beside.join(sidecar::POLICY_FILE).is_file().then_some(beside)
}

/// The complete configured inventory for operations that change folders or firewall rules.
pub fn plans(state_dir: &Path, dir: &Path) -> Result<Vec<Plan>, String> {
    let (folders, tier) = here(state_dir);
    let settings = folders.data_root.join(sidecar::SETTINGS_FILE);
    is_there(&settings)?;
    sidecar::managed_plans(dir, &settings, tier, &folders)
}

/// Resolve the installation inventory once. Only an absent implicit descriptor directory
/// means the package has no sidecars. An explicit directory always requires a valid policy.
#[cfg(any(windows, test))]
pub(crate) fn install_plans(
    state: &Path,
    given: Option<&Path>,
    exe: &Path,
) -> Result<Option<Vec<Plan>>, String> {
    let beside = exe.with_file_name("sidecars");
    let dir = given.unwrap_or(&beside);
    if given.is_none() && !is_there(dir)? {
        return Ok(None);
    }
    plans(state, dir).map(Some)
}

/// The folders and memory tier of this node: data root = the state folder's parent.
fn here(state_dir: &Path) -> (Folders, Tier) {
    let data_root = state_dir.parent().map(Path::to_path_buf).unwrap_or_else(|| state_dir.to_path_buf());
    let install = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
    let folders = Folders { install, data_root, state: state_dir.to_path_buf() };
    (folders, physical_memory().map(Tier::of).unwrap_or(Tier::Large))
}

/// The `icacls` arguments that make `dir` a sidecar's private folder: inheritance from
/// `ProgramData` cut (no Users), full control for SYSTEM and Administrators, modify for the
/// service's account; what is made inside inherits that.
pub fn private_dir_args(dir: &Path, account: &str) -> Vec<String> {
    vec![
        dir.display().to_string(),
        "/inheritance:r".into(),
        "/grant:r".into(),
        "*S-1-5-18:(OI)(CI)F".into(),
        "*S-1-5-32-544:(OI)(CI)F".into(),
        format!("{account}:(OI)(CI)M"),
    ]
}

/// SYSTEM and the Administrators group, the two besides the service that a private folder admits.
pub const SID_SYSTEM: &str = "S-1-5-18";
pub const SID_ADMINISTRATORS: &str = "S-1-5-32-544";

/// Whether a folder's DACL is private to the service: protected from inheritance (nothing from
/// `ProgramData`, whose Users may read), every allowing entry (`ace_type` 0) for SYSTEM,
/// Administrators or `service_sid`, and one for the service. `aces` are `(ace_type, SID string)`.
/// Fails closed: an entry other than a plain allow (0) or deny (1) one (object, callback or
/// conditional entries, which may grant) is refused, as the check cannot say whom it admits.
pub fn dacl_is_private(protected: bool, aces: &[(u8, String)], service_sid: &str) -> Result<(), String> {
    if !protected {
        return Err("it still inherits from its parent".into());
    }
    if let Some((kind, _)) = aces.iter().find(|(t, _)| *t > 1) {
        return Err(format!("it has an entry of type {kind}, which this check does not read"));
    }
    if let Some((_, sid)) = aces.iter().find(|(t, sid)| *t == 0 && ![SID_SYSTEM, SID_ADMINISTRATORS, service_sid].contains(&sid.as_str())) {
        return Err(format!("it also admits {sid}"));
    }
    if !aces.iter().any(|(t, sid)| *t == 0 && sid == service_sid) {
        return Err(format!("the service ({service_sid}) is not admitted"));
    }
    Ok(())
}

/// The rights (an access mask) with which an account changes a folder, what is in it, or who may.
pub(crate) const CHANGES: u32 = 0x0002 | 0x0004 | 0x0010 | 0x0040 | 0x0100 // write, append, EA, delete child, attributes
    | 0x0001_0000 | 0x0004_0000 | 0x0008_0000 // DELETE, WRITE_DAC, WRITE_OWNER
    | 0x1000_0000 | 0x4000_0000; // GENERIC_ALL, GENERIC_WRITE

/// Whether nobody but the accounts in `trusted` changes what has these entries
/// (`(ace_type, SID, mask)`). Fails closed as [`dacl_is_private`] does.
pub fn nobody_else_writes(aces: &[(u8, String, u32)], trusted: &[&str]) -> Result<(), String> {
    if let Some((kind, ..)) = aces.iter().find(|(t, ..)| *t > 1) {
        return Err(format!("it has an entry of type {kind}, which this check does not read"));
    }
    match aces.iter().find(|(kind, sid, mask)| *kind == 0 && mask & CHANGES != 0 && !trusted.contains(&sid.as_str())) {
        Some((_, sid, _)) => Err(format!("another account ({sid}) may change it")),
        None => Ok(()),
    }
}

/// Whether only SYSTEM, the Administrators and the service change the state folder, and the service
/// does. Others may read it: the job account asks for the node's status there.
pub fn only_the_service_writes(aces: &[(u8, String, u32)], service_sid: &str) -> Result<(), String> {
    nobody_else_writes(aces, &[SID_SYSTEM, SID_ADMINISTRATORS, service_sid])?;
    if !aces.iter().any(|(kind, sid, mask)| *kind == 0 && sid == service_sid && mask & CHANGES != 0) {
        return Err(format!("the service ({service_sid}) may not write in it"));
    }
    Ok(())
}

/// Whether what is at a path may stay where the service will believe it. `trusted` are SYSTEM, the
/// Administrators, the service and the administrator at work: one of them owns it (an owner may
/// always change who writes there), and nobody else may change it.
pub fn is_trusted(owner: &str, aces: &[(u8, String, u32)], trusted: &[&str]) -> Result<(), String> {
    only_theirs(owner, aces, trusted)
        .map_err(|why| format!("{why}, so it does not say which primary this node follows. Look at what is in it, delete it, then install again"))
}

/// Whether one of `trusted` owns it and nobody else may change it.
pub(crate) fn only_theirs(owner: &str, aces: &[(u8, String, u32)], trusted: &[&str]) -> Result<(), String> {
    if !trusted.contains(&owner) {
        return Err(format!("it belongs to another account ({owner})"));
    }
    nobody_else_writes(aces, trusted)
}

/// Whether something is at `path`, and is no link.
pub(crate) fn is_there(path: &Path) -> Result<bool, String> {
    match path.symlink_metadata() {
        Ok(data) if data.file_type().is_symlink() => Err(format!("{}: it is a link", path.display())),
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Refuses a folder that is a link or lies behind one: what is done to its access list would be
/// done elsewhere, and whoever owns the link chooses where.
pub fn no_link_in(folder: &Path) -> Result<(), String> {
    for part in folder.ancestors().filter(|part| !part.as_os_str().is_empty()) {
        is_there(part).map_err(|why| format!("{why}. Give --state-dir the folder itself"))?;
    }
    Ok(())
}

/// The folders of the pin and of the certificate, from the state folder in.
pub(crate) const PIN_WAYS: [&[&str]; 2] = [&[".config", "dreamference"], &[".local", "share", "dreamference", "cluster-tls"]];

/// What decides which primary the node follows, from the state folder in, as far as it is there:
/// the folder itself, those of the pin and of the certificate, and what they hold
/// (ragon-rs/remote-node `primary_pin`, `cluster_certificate`).
///
/// # Errors
/// One of them is a link, or cannot be looked at.
pub fn pin_places(state_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut places = Vec::new();
    if is_there(state_dir)? {
        places.push(state_dir.to_path_buf());
    }
    'ways: for way in PIN_WAYS {
        let mut folder = state_dir.to_path_buf();
        for name in way {
            folder.push(name);
            if !is_there(&folder)? {
                continue 'ways;
            }
            places.push(folder.clone());
        }
        let told = |e: std::io::Error| format!("{}: {e}", folder.display());
        for entry in std::fs::read_dir(&folder).map_err(told)? {
            let entry = entry.map_err(told)?;
            if entry.file_type().map_err(told)?.is_symlink() {
                return Err(format!("{}: it is a link", entry.path().display()));
            }
            places.push(entry.path());
        }
    }
    Ok(places)
}

/// What a look at a file or folder tells: its owner, its entries (`(ace_type, SID, mask)`),
/// which file it is (volume and file index), so that another one at the same path is noticed, and
/// the SHA-256 of what is in it (none for a folder), as one written over stays the same file.
#[derive(Clone, Debug, PartialEq)]
pub struct Access {
    pub owner: String,
    pub aces: Vec<(u8, String, u32)>,
    pub file: (u64, u64),
    pub content: Option<[u8; 32]>,
}

/// The SHA-256 of all that `file`, just opened, holds.
pub fn content_of(mut file: impl std::io::Read) -> std::io::Result<[u8; 32]> {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new();
    std::io::copy(&mut file, &mut hash)?;
    Ok(hash.finalize().into())
}

/// A place as a look found it: its path, which file was there, and what was in it.
pub type Seen = (PathBuf, (u64, u64), Option<[u8; 32]>);

/// Judges each of `places` ([`pin_places`]) by its owner and entries, which `access` reads, and
/// returns what it saw. Before the state folder is closed (`before` is none) that is where a file
/// shows that others could change what it says: closing takes the entries away that it inherits. A
/// folder may still admit them then; what they made in it is theirs, and refused for that. After it
/// is closed, `before` is what was seen before: each of those is still there, the same file, with
/// the same in it. Who may delete in a folder needs no right to the pin in it to take it away. The
/// entries are not compared: closing changes them.
pub fn judge(places: &[PathBuf], before: Option<&[Seen]>, trusted: &[&str], access: impl Fn(&Path) -> Result<Access, String>) -> Result<Vec<Seen>, String> {
    let mut seen = Vec::new();
    for place in places {
        let Access { owner, mut aces, file, content } = access(place)?;
        if before.is_none() && place.is_dir() {
            aces.clear();
        }
        is_trusted(&owner, &aces, trusted).map_err(|why| format!("{}: {why}", place.display()))?;
        seen.push((place.clone(), file, content));
    }
    for (place, file, content) in before.unwrap_or_default() {
        let what = match seen.iter().find(|(path, ..)| path == place) {
            None => "it is gone",
            Some((_, now, _)) if now != file => "another file is there",
            Some((.., now)) if now != content => "what is in it was changed",
            Some(_) => continue,
        };
        return Err(format!(
            "{}: {what} since the install began to close the state folder, so it does not say which primary this node followed. Find out who changed it, and check the node's primary, then install again",
            place.display()
        ));
    }
    Ok(seen)
}

/// Looks at what decides which primary the node follows, has `close` close the state folder, and
/// looks again: nobody else adds to it then, and what was seen first has to be there still.
///
/// # Errors
/// `close` failed, or [`judge`] refuses something in one of the looks.
pub fn close_between_looks(
    state_dir: &Path,
    trusted: &[&str],
    access: impl Fn(&Path) -> Result<Access, String>,
    close: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    second_look(state_dir, trusted, access, close).map(|_| ())
}

/// [`close_between_looks`], and what the second look saw.
fn second_look(
    state_dir: &Path,
    trusted: &[&str],
    access: impl Fn(&Path) -> Result<Access, String>,
    close: impl FnOnce() -> Result<(), String>,
) -> Result<Vec<Seen>, String> {
    let before = judge(&pin_places(state_dir)?, None, trusted, &access)?;
    close()?;
    no_link_in(state_dir)?;
    judge(&pin_places(state_dir)?, Some(&before), trusted, &access)
}

/// The `icacls` arguments that close the state folder: a sidecar's private folder, and who installs
/// the service reads the status there, as they may ask the service without elevation
/// (`service_sddl`). SYSTEM keeps the full control it has.
pub fn state_dir_args(state_dir: &Path, account: &str, installer: &str) -> Vec<String> {
    let mut args = private_dir_args(state_dir, account);
    if installer != SID_SYSTEM {
        args.extend(["/grant:r".into(), format!("*{installer}:(OI)(CI)RX")]);
    }
    args
}

/// Makes the service's state folder, which holds the pin of the node's primary, one that nobody but
/// SYSTEM, the Administrators and the service changes. A folder that others may write in (one below
/// `ProgramData` or on a data drive inherits that) is cut from its parent as a sidecar's is; one
/// that is closed already keeps its entries (install.ps1 lets the job account read there).
///
/// # Errors
/// It is a link, it could not be closed, something in it is another account's to change or could
/// not be looked at, it was taken away, replaced or written to meanwhile, another program holds it
/// open to do so or so that it cannot be made anew, or an earlier install was cut off meanwhile.
#[cfg(windows)]
pub fn close_state_dir(state_dir: &Path, account: &str) -> Result<(), String> {
    let told = |why: String| format!("{}: {why}", state_dir.display());
    let icacls = |args: &[String]| -> Result<(), String> {
        let out = std::process::Command::new(ragon_safegit::programs::system("icacls.exe")).args(args).output().map_err(|e| format!("icacls: {e}"))?;
        if out.status.success() { Ok(()) } else { Err(told(format!("icacls: {}", String::from_utf8_lossy(&out.stdout).trim()))) }
    };
    let service = win::account_sid(account)?;
    let installer = crate::windows_service::current_user_sid().map_err(|e| e.to_string())?;
    let trusted = [SID_SYSTEM, SID_ADMINISTRATORS, &service, &installer];
    win::enable_backup();
    // Refused before anything is changed.
    no_link_in(state_dir)?;
    std::fs::create_dir_all(state_dir).map_err(|e| told(e.to_string()))?;
    close_and_look_alone(state_dir, &trusted, || {
        let dir = state_dir.display().to_string();
        // Asked before the grant: it has Windows take the entries of the folder above anew, and that
        // one may be closed by now, so who could write here would not show any more.
        let open = nobody_else_writes(&win::access(state_dir)?.aces, &[SID_SYSTEM, SID_ADMINISTRATORS, &service]).is_err();
        icacls(&[dir.clone(), "/grant".into(), format!("{account}:(OI)(CI)M")])?;
        if open || only_the_service_writes(&win::access(state_dir)?.aces, &service).is_err() {
            // The administrator's own account only reads there, so it must not own it either.
            icacls(&[dir, "/setowner".into(), format!("*{SID_ADMINISTRATORS}")])?;
            icacls(&state_dir_args(state_dir, account, &installer))?;
            only_the_service_writes(&win::access(state_dir)?.aces, &service).map_err(told)?;
        }
        Ok(())
    })
}

/// [`close_between_looks`] with what Windows says of each place. Closing a folder ends no handle, so
/// the second look also refuses a place that somebody still holds open to write or delete it. A handle
/// that may only change the access list shows in no look: all of it is made anew after them
/// ([`crate::state_renewal`]), and has to be what the second look saw.
#[cfg(windows)]
fn close_and_look_alone(state_dir: &Path, trusted: &[&str], close: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    crate::state_renewal::none_was_cut_off(state_dir)?;
    let closed = std::cell::Cell::new(false);
    let seen = second_look(state_dir, trusted, |place| if closed.get() { win::access_alone(place) } else { win::access(place) }, || {
        close()?;
        closed.set(true);
        Ok(())
    })?;
    let same_in = |folder: &Path| {
        let now = judge(&pin_places(folder)?, Some(&[]), trusted, win::access_alone)?;
        if within(state_dir, &seen) == within(folder, &now) {
            return Ok(());
        }
        Err(format!("{}: the pin or the certificate was changed while the install made its folders anew. Find out who changed it, and check the node's primary, then install again", folder.display()))
    };
    crate::state_renewal::renew(state_dir, same_in)?;
    same_in(state_dir)
}

/// What a look saw, by the path from `folder` in, with what each file holds: the same for a copy.
#[cfg(windows)]
fn within<'a>(folder: &Path, seen: &'a [Seen]) -> std::collections::BTreeMap<&'a Path, Option<[u8; 32]>> {
    seen.iter().map(|(place, _, content)| (place.strip_prefix(folder).unwrap_or(place), *content)).collect()
}

/// How an update closes a sidecar's folder while the service `name` is in `state`: all of it is made anew,
/// which only goes once the service is stopped. An update has stopped it by then.
///
/// # Errors
/// The service is at work, is not there, or what it does is not known.
pub(crate) fn reach_of_update(name: &str, state: Result<Option<&str>, String>) -> Result<Reach, String> {
    match state {
        Ok(Some("stopped")) => Ok(Reach::Kept),
        Ok(Some(at_work @ ("running" | "start_pending" | "stop_pending" | "continue_pending" | "pause_pending" | "paused"))) => {
            Err(format!("service {name} is at work ({at_work}), and what it has open cannot be made anew beside it. Stop it (`ragon server stop`), then prepare again"))
        }
        Ok(Some(other)) => Err(format!("service {name}: Windows says it is in a state that is not known here ({other:?}). Stop it, then update again")),
        Ok(None) => Err(format!("service {name} is not installed: run {} first", crate::cli::install_advice(name))),
        Err(why) => Err(format!("service {name}: whether it is stopped cannot be read: {why}")),
    }
}

/// Makes each sidecar's own folder (`{data_dir}`: `ProgramData\Ragon\<id>`) private to the service's
/// account, SYSTEM and Administrators (a bridge keeps its keys there); switched-off ones too, so one
/// switched on later finds its folder ready. Run by the elevated install, before the service ever ran:
/// what an existing folder holds is looked at too. Returns the folders made, with what is to be said of each.
/// Not while another run is at work on them ([`crate::cli::hold_folders`]).
pub fn make_first_private_dirs(
    state_dir: &Path,
    plans: &[Plan],
    account: &str,
) -> Result<Vec<OwnFolder>, String> {
    let _held = crate::cli::hold_folders(state_dir)?;
    private_dirs(state_dir, plans, account, Reach::All, private_dir)
}

/// Each sidecar's own folder, whether it is there or not.
pub fn own_folders(state_dir: &Path, plans: &[Plan]) -> Vec<PathBuf> {
    let state_dir = std::path::absolute(state_dir).unwrap_or_else(|_| state_dir.to_path_buf());
    let (folders, _) = here(&state_dir);
    plans.iter().map(|plan| folders.data(&plan.id)).collect()
}

/// A private folder that was made, and what there is to say of what it held.
pub type OwnFolder = (PathBuf, Vec<String>);

/// One private folder: [`crate::beside_state::close_folder`]; elsewhere than on Windows it is only made.
#[cfg(windows)]
use crate::beside_state::close_folder as private_dir;
#[cfg(not(windows))]
fn private_dir(dir: &Path, _account: &str, _reach: Reach) -> Result<Vec<String>, String> {
    std::fs::create_dir_all(dir).map(|()| Vec::new()).map_err(|e| format!("{}: {e}", dir.display()))
}

/// Puts back what an update that was cut off had set aside of the folders of the sidecars that `dir`
/// describes ([`crate::beside_state`], `put_back`), before the service `name` starts and they are made
/// again without what was in them. Elsewhere than on Windows no update sets one aside. The caller has
/// [`crate::cli::hold_folders`] and keeps it until the service has started. Returns what there is to say.
///
/// # Errors
/// The descriptors, the service's account or a folder cannot be read, or one cannot be put back.
#[cfg(windows)]
pub fn put_folders_back(name: &str, state_dir: &Path, dir: &Path) -> Result<Vec<String>, String> {
    let account = crate::windows_service::account(name).map_err(|e| e.to_string())?;
    let account = service_account_name(&account.ok_or_else(|| format!("service {name} is not installed"))?);
    folders_back(state_dir, &plans(state_dir, dir)?, |folder| crate::beside_state::put_folder_back(folder, &account))
}

/// Has `back` put back the folder of each of `plans`; the first that it cannot is the error.
#[cfg(any(windows, test))]
pub(crate) fn folders_back(
    state_dir: &Path,
    plans: &[Plan],
    back: impl Fn(&Path) -> Result<Option<String>, String>,
) -> Result<Vec<String>, String> {
    let mut said = Vec::new();
    for folder in own_folders(state_dir, plans) {
        said.extend(back(&folder)?);
    }
    Ok(said)
}

/// See the one for Windows.
///
/// # Errors
/// None here.
#[cfg(not(windows))]
pub fn put_folders_back(_name: &str, _state_dir: &Path, _dir: &Path) -> Result<Vec<String>, String> {
    Ok(Vec::new())
}

/// Has `close` make and close the folder of each of `plans` for the service's `account`.
pub(crate) fn private_dirs(
    state_dir: &Path,
    plans: &[Plan],
    account: &str,
    reach: Reach,
    close: impl Fn(&Path, &str, Reach) -> Result<Vec<String>, String>,
) -> Result<Vec<OwnFolder>, String> {
    let (folders, _) = here(state_dir);
    let mut made = Vec::new();
    for plan in plans {
        let dir = folders.data(&plan.id);
        let said = close(&dir, account, reach)?;
        made.push((dir, said));
    }
    Ok(made)
}

/// The firewall rules of the plans: an inbound rule per `lan` port of a sidecar that is on, and an
/// inbound and an outbound block for every `confined` sidecar's program, on or off (a block costs
/// nothing while it is off, and is there before its setup switches it on, with no elevated step).
pub fn firewall_rules(plans: &[Plan]) -> Vec<crate::firewall::SidecarRule> {
    plans
        .iter()
        .flat_map(|p| {
            let program = p.program.display().to_string();
            let inbound = p.ports.iter().filter(|q| p.enabled && q.bind == Bind::Lan).map(|q| crate::firewall::SidecarRule {
                id: p.id.clone(),
                port_name: q.name.clone(),
                program: program.clone(),
                port: q.port,
                block: None,
            });
            let confined = if p.network == Network::Confined { &crate::firewall::Block::BOTH[..] } else { &[] };
            let blocks = confined.iter().map(|b| crate::firewall::SidecarRule {
                id: p.id.clone(),
                port_name: b.key().to_string(),
                program: program.clone(),
                port: 0,
                block: Some(*b),
            });
            inbound.chain(blocks).collect::<Vec<_>>()
        })
        .collect()
}

/// The fleet `server run` holds: the descriptors in `sidecars_dir` (the installed pieces) and the
/// processes the launcher's hooks hand over (`(name, command line)`, up while they run). A
/// descriptor that cannot be read is skipped with a line through `say`; the others still run.
pub fn build(
    state_dir: &Path,
    sidecars_dir: Option<&Path>,
    handed: Vec<(String, Vec<String>)>,
    browse: Option<Browse>,
    say: &dyn Fn(&str),
) -> Fleet {
    build_with_level(state_dir, sidecars_dir, handed, browse, None, say)
}

pub(crate) fn build_with_level(
    state_dir: &Path,
    sidecars_dir: Option<&Path>,
    handed: Vec<(String, Vec<String>)>,
    browse: Option<Browse>,
    level: Option<crate::cli::AirgapReader>,
    say: &dyn Fn(&str),
) -> Fleet {
    let (folders, tier) = here(state_dir);
    let data_root = folders.data_root.clone();
    let settings_path = data_root.join(sidecar::SETTINGS_FILE);
    // The handed-over processes keep the logs where they always were: the state directory. Their
    // plans come from the same policy and settings as the descriptors', and count in its budget.
    let handed_folders = Folders { install: PathBuf::new(), data_root: state_dir.to_path_buf(), state: state_dir.to_path_buf() };
    let handed_plans = |policy: &Policy, settings: &Settings| -> Vec<Plan> {
        handed
            .iter()
            .filter_map(|(name, argv)| {
                let mut plan = match Descriptor::process(name, argv)?.plan(policy, settings, tier, &handed_folders) {
                    Ok(plan) => plan,
                    Err(e) => {
                        say(&format!("sidecar not started: {name}: {e}"));
                        return None;
                    }
                };
                plan.log_path = state_dir.join(format!("{name}.log"));
                Some(plan)
            })
            .collect()
    };
    let unbounded = || Policy {
        budget_small_mb: u64::MAX >> 21,
        budget_large_mb: u64::MAX >> 21,
        gpu_small_mb: None,
        gpu_large_mb: None,
        rules: Default::default(),
        default: sidecar::Rule {
            share_mb: 512,
            cpu_share_mb: None,
            shed_rank: 5,
            start_small: sidecar::StartMode::Always,
            start_large: sidecar::StartMode::Always,
            enabled: true,
        },
    };
    let mut plans = None;
    let mut gpu_budget_mb = None;
    let mut budget_mb = None;
    let mut switch: Option<crate::fleet::SwitchOf> = None;
    if let Some(dir) = self::sidecars_dir(sidecars_dir).as_deref() {
        match sidecar::load_with(dir, &settings_path, tier, &folders, handed_plans) {
            Ok(loaded) => {
                for refused in &loaded.refused {
                    say(&format!("sidecar not started: {refused}"));
                }
                gpu_budget_mb = loaded.gpu_budget_mb;
                budget_mb = loaded.budget_mb;
                plans = Some(loaded.plans);
                // `ragon node remote setup` and `remove` switch their sidecars in the settings while
                // the node runs, then leave a start or stop request: the switch is read again then.
                let (dir, settings_path) = (dir.to_path_buf(), settings_path.clone());
                switch = Some(Arc::new(move |id: &str| sidecar::switched_on(&dir, &settings_path, id)));
            }
            Err(e) => say(&format!("no sidecars started: {e}")),
        }
    }
    // No descriptors (or none readable): the handed-over processes alone, with no budget to keep.
    let plans = plans.unwrap_or_else(|| handed_plans(&unbounded(), &Settings::default()));
    let check: PortCheck = Arc::new(check_port);
    let flag = Arc::new(AtomicBool::new(false));
    let fleet = Fleet::new(plans, |plan| make_with_level(plan, &flag, browse.as_ref().map(|b| (b, state_dir)), level.as_ref()), check)
        .with_airgap_flag(flag.clone())
        .with_gpu_budget(gpu_budget_mb)
        .with_budget(tier, budget_mb)
        .with_memory(Arc::new(memory_of), Box::new(available_memory))
        .with_detail(Arc::new(status_detail));
    match switch {
        Some(switch) => fleet.with_switch(switch),
        None => fleet,
    }
}

/// The longest detail a status line carries, its `...` included.
pub const DETAIL_MAX: usize = 120;
/// The whole of one `GET /status`, connect to last byte, by the wall clock.
pub const DETAIL_DEADLINE: Duration = Duration::from_secs(1);
/// The most of a `/status` answer that is read.
const DETAIL_READ_MAX: usize = 16 * 1024;

/// A healthy http sidecar's own detail: its optional `GET /status` on the health port answering
/// `{"detail": "..."}` (interface page I2). None for anything else, and never later than
/// [`DETAIL_DEADLINE`] after the call, however slowly the sidecar answers.
pub fn status_detail(plan: &Plan) -> Option<String> {
    let (Health::Http { .. }, Some(port)) = (&plan.health, plan.health_port()) else { return None };
    detail_at(port)
}

/// [`status_detail`] of the sidecar whose health port is `port`.
pub fn detail_at(port: u16) -> Option<String> {
    detail_from_answer(&get_json_response(port, "/status")?)
}

/// Voice's health response reports the live inference backend, including an in-process fallback.
pub(crate) fn voice_on_cpu(plan: &Plan) -> bool {
    let (Health::Http { path, .. }, Some(port)) = (&plan.health, plan.health_port()) else { return false };
    get_json_response(port, path)
        .and_then(|raw| json_from_answer(&raw))
        .is_some_and(|body| body.get("backend").and_then(crate::json::Value::as_str) == Some("cpu"))
}

fn get_json_response(port: u16, path: &str) -> Option<String> {
    let deadline = Instant::now() + DETAIL_DEADLINE;
    let left = || deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero());
    let mut stream = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), left()?).ok()?;
    stream.set_write_timeout(left()).ok()?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: application/json\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).ok()?;
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    while raw.len() < DETAIL_READ_MAX {
        let Some(wait) = left() else { break };
        stream.set_read_timeout(Some(wait)).ok()?;
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => raw.extend_from_slice(&chunk[..n.min(DETAIL_READ_MAX - raw.len())]),
        }
    }
    Some(String::from_utf8_lossy(&raw).into_owned())
}

/// The detail of a raw HTTP answer: a 200 whose body holds `{"detail": "<text>"}` (a chunked body
/// of one chunk too). The text is made one line of printable characters, [`DETAIL_MAX`] at most.
pub fn detail_from_answer(raw: &str) -> Option<String> {
    let value = json_from_answer(raw)?;
    let text: String = value.get("detail")?.as_str()?.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return None;
    }
    if text.chars().count() <= DETAIL_MAX {
        return Some(text);
    }
    let cut = text.char_indices().nth(DETAIL_MAX - 3).map_or(text.len(), |(i, _)| i);
    Some(format!("{}...", &text[..cut]))
}

fn json_from_answer(raw: &str) -> Option<crate::json::Value> {
    let (head, body) = raw.split_once("\r\n\r\n")?;
    if crate::probe::parse_status_line(head.as_bytes())? != 200 {
        return None;
    }
    let (open, close) = (body.find('{')?, body.rfind('}')?);
    if close < open {
        return None;
    }
    crate::json::parse(&body[open..=close]).ok()
}

/// The requests waiting in the state directory, oldest first, removed as they are read:
/// `(true, id)` to start, `(false, id)` to stop.
pub fn take_requests(state_dir: &Path) -> Vec<(bool, String)> {
    collect_requests(state_dir, || {})
}

fn collect_requests(state_dir: &Path, after_scan: impl FnOnce()) -> Vec<(bool, String)> {
    let Ok(entries) = std::fs::read_dir(state_dir) else { return Vec::new() };
    static SCAN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let claim = format!(".taking-{}-{}", std::process::id(), SCAN.fetch_add(1, Ordering::Relaxed));
    let mut found: Vec<(std::time::SystemTime, bool, String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let rest = name.to_str()?.strip_prefix(REQUEST_PREFIX)?;
            let (start, id) = match rest.split_once('-')? {
                ("start", id) => (true, id),
                ("stop", id) => (false, id),
                _ => return None,
            };
            if !sidecar::id_ok(id) || !entry.file_type().ok()?.is_file() {
                return None;
            }
            // Detach the marker before reading its time, so a writer can leave another request
            // under the original name while this scan is sorting or removing the claimed files.
            let claimed = state_dir.join(format!("{claim}-{rest}"));
            std::fs::rename(entry.path(), &claimed).ok()?;
            let when = claimed.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            Some((when, start, id.to_string(), claimed))
        })
        .collect();
    found.sort();
    after_scan();
    found
        .into_iter()
        .map(|(_, start, id, claimed)| {
            let _ = std::fs::remove_file(claimed);
            (start, id)
        })
        .collect()
}

/// `server sidecar <start|stop> <id> [--state-dir D]`: leaves the request for the running
/// supervisor, which picks it up within two seconds.
///
/// `server sidecar firewall [--name N] [--state-dir D] [--sidecars-dir D]` (administrator): makes
/// the `lan` ports' firewall rules afresh after a port changed in the settings. It and `prepare`,
/// which an update runs, also make the rules of the ports a paired node holds where they are
/// missing or changed ([`crate::firewall::door_script`]), as `server start` does for a tree without sidecars.
///
/// `server sidecar prepare [--name N] [--state-dir D] [--sidecars-dir D]` (administrator, installed
/// service): [`prepare_step`], what `ragon update` runs with a new tree's ragon before any of its
/// sidecars starts.
///
/// `server sidecar check [--name N] [--state-dir D] [--sidecars-dir D]`: whether `prepare` would take
/// the descriptors and the settings. It makes nothing and the service may run: `ragon update` asks a
/// new tree's ragon before it stops the node.
pub fn request_cli(args: &[String], default_state_dir: PathBuf) -> i32 {
    let usage = "usage: server sidecar <start|stop> <id> [--state-dir D]\n       server sidecar firewall [--name N] [--state-dir D] [--sidecars-dir D]\n       server sidecar prepare [--name N] [--state-dir D] [--sidecars-dir D]\n       server sidecar check [--name N] [--state-dir D] [--sidecars-dir D]";
    let mut state_dir = default_state_dir;
    let mut name = crate::cli::DEFAULT_SERVICE_NAME.to_string();
    let mut dir = None;
    let mut words = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let target = match a.as_str() {
            "--state-dir" | "--name" | "--sidecars-dir" => a.as_str(),
            _ => {
                words.push(a.as_str());
                continue;
            }
        };
        let Some(value) = it.next() else {
            eprintln!("{usage}");
            return 2;
        };
        match target {
            "--state-dir" => state_dir = PathBuf::from(value),
            "--name" => name = value.clone(),
            _ => dir = Some(PathBuf::from(value)),
        }
    }
    if words == ["firewall"] || words == ["prepare"] || words == ["check"] {
        if !crate::firewall::service_name_ok(&name) {
            eprintln!("--name {name:?}: letters, digits, '_' and '-' only, and no '-SC-'");
            return 2;
        }
        if words == ["prepare"] {
            return prepare_cli(&name, &state_dir, dir.as_deref());
        }
        if words == ["check"] {
            return check_cli(&state_dir, dir.as_deref());
        }
        return firewall_cli(&name, &state_dir, dir.as_deref());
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

fn check_cli(state_dir: &Path, dir: Option<&Path>) -> i32 {
    let Some(dir) = sidecars_dir(dir) else {
        eprintln!("no sidecars folder: pass --sidecars-dir");
        return 2;
    };
    match plans(state_dir, &dir) {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn firewall_cli(name: &str, state_dir: &Path, dir: Option<&Path>) -> i32 {
    let Some(dir) = sidecars_dir(dir) else {
        eprintln!("no sidecars folder: pass --sidecars-dir");
        return 2;
    };
    let rules = match plans(state_dir, &dir) {
        Ok(plans) => firewall_rules(&plans),
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    #[cfg(windows)]
    {
        if let Err(e) = crate::firewall::apply_doors(name).and_then(|()| crate::firewall::apply_sidecars(name, &rules)) {
            eprintln!("{e} (run it as an administrator)");
            return 1;
        }
        for r in &rules {
            println!("{}", r.describe(name));
        }
        0
    }
    #[cfg(not(windows))]
    {
        // The Linux and Mac nodes keep their own firewall handling; the rules are shown, not made.
        for r in &rules {
            println!("would make {}", r.describe(name).trim_start_matches("firewall: "));
        }
        0
    }
}

/// The account name a service's configuration holds (`QueryServiceConfigW`), as `LookupAccountName`
/// and `icacls` take it: `LocalSystem` is `NT AUTHORITY\SYSTEM`, a local `.\name` is `name`.
pub fn service_account_name(start_name: &str) -> String {
    let name = start_name.trim();
    if name.is_empty() || name.eq_ignore_ascii_case("LocalSystem") {
        return r"NT AUTHORITY\SYSTEM".into();
    }
    name.strip_prefix(".\\").unwrap_or(name).to_string()
}

/// One line: every run of whitespace (PowerShell's and icacls' line breaks too) made one space.
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `server sidecar prepare`: for every sidecar the descriptors describe (switched off ones too), its
/// own folder made private to the installed service's account and read back (`dirs`,
/// [`private_dirs`], only while the service's `state` allows it, [`reach_of_update`]), then the sidecar
/// firewall rules made afresh as `server sidecar firewall` makes them (`apply`, [`crate::firewall::apply_sidecars`], which reads every rule back
/// by its name after the run). `account` is the installed service's account, `None` when it is not
/// installed. Returns the lines to print; an error is one line naming the sidecar (or the rule,
/// whose name holds the sidecar's id) and what failed. A service that is not known to be stopped
/// is refused before anything is made, and so is another run on the same folders
/// ([`crate::cli::hold_folders`]). A descriptor the loader refuses is left out
/// here as it is at every start: it is never started, so it needs neither folder nor rule.
pub fn prepare_step(
    name: &str,
    state_dir: &Path,
    plans: Result<Vec<Plan>, String>,
    account: impl FnOnce(&str) -> Result<Option<String>, String>,
    state: impl Fn(&str) -> Result<Option<&'static str>, String>,
    dirs: impl Fn(&Path, &[Plan], &str, Reach) -> Result<Vec<OwnFolder>, String>,
    apply: impl FnOnce(&str, &[crate::firewall::SidecarRule]) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let plans = plans.map_err(|e| one_line(&format!("sidecar descriptors: {e}")))?;
    let account = match account(name) {
        Ok(Some(account)) => service_account_name(&account),
        Ok(None) => return Err(format!("service {name} is not installed: run {} first", crate::cli::install_advice(name))),
        Err(e) => return Err(one_line(&format!("service {name}: its account cannot be read: {e}"))),
    };
    // Before the look at the service and until the last folder is made: an update that is undone holds
    // them until the service runs, so a service seen stopped here is not being started.
    let _held = crate::cli::hold_folders(state_dir).map_err(|e| one_line(&format!("{e}; nothing was changed")))?;
    let reach = || reach_of_update(name, state(name)).map_err(|e| one_line(&e));
    // Before any folder and any rule, and also where no sidecar has a folder.
    reach().map_err(|e| format!("{e}; nothing was changed"))?;
    let mut lines = Vec::new();
    for plan in &plans {
        let reach = reach().map_err(|e| format!("sidecar {}: its folder was not looked at: {e}", plan.id))?;
        let made = dirs(state_dir, std::slice::from_ref(plan), &account, reach).map_err(|e| one_line(&format!("sidecar {}: its folder: {e}", plan.id)))?;
        for (dir, said) in made {
            lines.extend(said);
            lines.push(format!("sidecar folder: {} (SYSTEM, Administrators, {account}; checked)", dir.display()));
        }
    }
    let rules = firewall_rules(&plans);
    apply(name, &rules).map_err(|e| one_line(&format!("sidecar firewall rules: {e}")))?;
    lines.extend(rules.iter().map(|r| r.describe(name)));
    Ok(lines)
}

fn prepare_cli(name: &str, state_dir: &Path, dir: Option<&Path>) -> i32 {
    let Some(dir) = sidecars_dir(dir) else {
        eprintln!("sidecar prepare: no sidecars folder: pass --sidecars-dir");
        return 2;
    };
    #[cfg(windows)]
    let done = prepare_step(
        name,
        state_dir,
        plans(state_dir, &dir),
        |n| crate::windows_service::account(n).map_err(|e| e.to_string()),
        |n| Ok(crate::windows_service::query(n).map_err(|e| e.to_string())?.map(|service| service.state)),
        |state_dir, plans, account, reach| private_dirs(state_dir, plans, account, reach, private_dir),
        |name, rules| crate::firewall::apply_doors(name).and_then(|()| crate::firewall::apply_sidecars(name, rules)),
    );
    // The Linux and Mac nodes keep their own folders and firewall: the folders are made, the rules
    // shown, not made.
    #[cfg(not(windows))]
    let at_reach = |state_dir: &Path, plans: &[Plan], account: &str, reach| private_dirs(state_dir, plans, account, reach, private_dir);
    #[cfg(not(windows))]
    let done = prepare_step(name, state_dir, plans(state_dir, &dir), |_| Ok(Some("the service's account".into())), |_| Ok(Some("stopped")), at_reach, |_, _| Ok(()))
        .map(|lines| lines.into_iter().map(|l| l.strip_prefix("firewall: ").map_or(l.clone(), |r| format!("would make {r}"))).collect::<Vec<_>>());
    match done {
        Ok(lines) => {
            for line in lines {
                println!("{line}");
            }
            0
        }
        Err(e) => {
            eprintln!("sidecar prepare: {e}");
            1
        }
    }
}

/// Writes the status lines and the cards when either changed; `last` holds what was written (empty
/// before the first write, which therefore always happens: a run with no sidecars replaces the
/// previous run's files with its empty snapshot).
pub fn write_status(state_dir: &Path, fleet: &Fleet, now: Instant, last: &mut String) {
    let mut lines = fleet.status_lines(now).join("\n");
    if !lines.is_empty() {
        lines.push('\n');
    }
    let state = fleet.state(now).to_json_pretty();
    let written = format!("{lines}\u{0}{state}");
    if written == *last {
        return;
    }
    if write_replace(&state_dir.join(STATUS_LINES), &lines).is_ok() && write_replace(&state_dir.join(STATE), &state).is_ok() {
        *last = written;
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
    fn a_status_answer_gives_one_short_line_and_anything_else_none() {
        let ok = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"detail\": \"overlay peer-address\\nup\"}";
        assert_eq!(detail_from_answer(ok).as_deref(), Some("overlay peer-address up"));
        let chunked = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1c\r\n{\"detail\": \"3 engines paused\"}\r\n0\r\n\r\n";
        assert_eq!(detail_from_answer(chunked).as_deref(), Some("3 engines paused"));
        assert_eq!(detail_from_answer("HTTP/1.1 404 Not Found\r\n\r\n{\"detail\": \"x\"}"), None);
        assert_eq!(detail_from_answer("HTTP/1.1 200 OK\r\n\r\n{\"other\": 1}"), None);
        assert_eq!(detail_from_answer("HTTP/1.1 200 OK\r\n\r\n} nothing here {"), None);
        assert_eq!(detail_from_answer("HTTP/1.1 200 OK\r\n\r\n}{"), None);
        assert_eq!(detail_from_answer("HTTP/1.1 200 OK\r\n\r\n{\"detail\": \"  \"}"), None);
        let long = format!("HTTP/1.1 200 OK\r\n\r\n{{\"detail\": \"{}\"}}", "\u{e9}".repeat(300));
        assert_eq!(detail_from_answer(&long).unwrap().chars().count(), DETAIL_MAX);
        let exact = format!("HTTP/1.1 200 OK\r\n\r\n{{\"detail\": \"{}\"}}", "a".repeat(DETAIL_MAX));
        assert_eq!(detail_from_answer(&exact).unwrap(), "a".repeat(DETAIL_MAX));
    }

    /// A plan for `program args` with a process health check and a 2 s `stop_grace_s`, its log in `dir`.
    fn graced(dir: &Path, id: &str, program: &str, args: &[&str]) -> Plan {
        let args: Vec<String> = args.iter().map(|a| format!("{a:?}")).collect();
        let text = format!(
            r#"{{"schema": 1, "id": "{id}", "program": {program:?}, "args": [{}], "health": {{"kind": "process"}}, "stop_grace_s": 2}}"#,
            args.join(", ")
        );
        let folders = Folders { install: dir.to_path_buf(), data_root: dir.to_path_buf(), state: dir.to_path_buf() };
        std::fs::create_dir_all(folders.logs()).unwrap();
        let policy = Policy::parse(include_str!("../sidecars/policy.json"), "policy").unwrap();
        Descriptor::parse(&text, id).unwrap().plan(&policy, &Settings::default(), Tier::Large, &folders).unwrap()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_stop_is_orderly_within_the_grace_and_a_kill_once_it_expires() {
        use crate::core::Engine;
        let dir = std::env::temp_dir().join(format!("sidecar-grace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let flag = Arc::new(AtomicBool::new(false));
        // Ends by itself on SIGTERM, leaving a word.
        let bye = dir.join("bye");
        let script = format!("trap 'echo bye > {}; exit 0' TERM; while :; do sleep 0.1; done", bye.display());
        let (mut polite, _) = make(&graced(&dir, "polite", "/bin/sh", &["-c", &script]), &flag);
        polite.start().unwrap();
        std::thread::sleep(Duration::from_millis(400));
        let asked = Instant::now();
        polite.kill().unwrap();
        assert!(asked.elapsed() < Duration::from_millis(1500), "{:?}", asked.elapsed());
        assert_eq!(std::fs::read_to_string(&bye).unwrap().trim(), "bye", "it ran its own shutdown");
        // Ignores SIGTERM: killed when the 2 s grace is over, not before, not much after.
        let (mut stubborn, _) = make(&graced(&dir, "stubborn", "/bin/sh", &["-c", "trap '' TERM; while :; do sleep 0.1; done"]), &flag);
        let pid = stubborn.start().unwrap();
        std::thread::sleep(Duration::from_millis(400));
        let asked = Instant::now();
        stubborn.kill().unwrap();
        let took = asked.elapsed();
        assert!(took >= Duration::from_secs(2) && took < Duration::from_millis(3500), "{took:?}");
        assert!(!Path::new(&format!("/proc/{pid}")).exists(), "killed and reaped");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The forge's descriptor (b-forge's forge.json, as it reads) is handed the
    /// `_ragon-forge._tcp` browse by the key it advertises; another sidecar is not.
    #[test]
    fn the_sidecar_that_advertises_the_forge_is_handed_its_browse_and_no_other() {
        let forge = r#"{"schema": 1, "id": "forge", "label": "Forge", "program": "ragon-forge.exe",
            "args": ["serve", "--root", "{data_dir}", "--http", "{port:http}", "--ssh", "{port:ssh}"],
            "ports": [{"name": "http", "port": 3200, "bind": "lan", "advertise": "forge"},
                      {"name": "ssh", "port": 2222, "bind": "lan", "advertise": "forge-ssh"}],
            "health": {"kind": "http", "port": "http", "path": "/api/healthz", "timeout_s": 2},
            "network": "local"}"#;
        let dir = std::env::temp_dir().join(format!("sidecar-browses-{}", std::process::id()));
        let folders = Folders { install: dir.clone(), data_root: dir.clone(), state: dir.clone() };
        let policy = Policy::parse(include_str!("../sidecars/policy.json"), "policy").unwrap();
        let plan = |text: &str, id: &str| Descriptor::parse(text, id).unwrap().plan(&policy, &Settings::default(), Tier::Large, &folders).unwrap();
        assert_eq!(plan(forge, "forge").browses(), Some("_ragon-forge._tcp"));
        assert_eq!(plan(&forge.replace("\"advertise\": \"forge\"", "\"advertise\": \"web\""), "forge").browses(), None);
        assert_eq!(graced(&dir, "plain", "/bin/sh", &[]).browses(), None);
        assert_eq!(found_file(Path::new("state"), "forge"), Path::new("state").join("forge-found.json"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real start: the answer is written and named by `--found` on the command line the
    /// sidecar gets; a browse with no answer to trust starts nothing (the fleet holds it), none
    /// needed starts without the flag, and the file of an earlier start never stays behind.
    #[cfg(target_os = "linux")]
    #[test]
    fn each_start_hands_over_a_fresh_answer_or_none_and_never_an_old_one() {
        use crate::core::Engine;
        use std::sync::Mutex;
        let dir = std::env::temp_dir().join(format!("sidecar-found-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = dir.join("state");
        std::fs::create_dir_all(&state).unwrap();
        let (args_seen, file_seen) = (dir.join("args"), dir.join("seen"));
        // Writes the arguments it was handed, and what the file it was pointed at holds.
        let script = format!(
            "for a in \"$@\"; do printf '%s|' \"$a\"; done > {}; if [ \"$1\" = --found ]; then cat \"$2\" > {}; fi",
            args_seen.display(),
            file_seen.display()
        );
        let mut plan = graced(&dir, "forge", "/bin/sh", &["-c", &script, "sh"]);
        plan.ports.push(sidecar::PortSpec { name: "http".into(), port: 3200, bind: Bind::Lan, advertise: Some("forge".into()) });
        let answer: Arc<Mutex<BrowseAnswer>> = Arc::new(Mutex::new(None));
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let browse: Browse = {
            let (answer, asked) = (answer.clone(), asked.clone());
            Arc::new(move |service: &str| {
                asked.lock().unwrap().push(service.to_string());
                answer.lock().unwrap().clone()
            })
        };
        let flag = Arc::new(AtomicBool::new(false));
        let (mut forge, _) = make_browsing(&plan, &flag, Some((&browse, &state)));
        let file = found_file(&state, "forge");
        let run = |forge: &mut Box<dyn Engine + Send>| {
            let _ = std::fs::remove_file(&file_seen);
            forge.start().unwrap();
            let until = Instant::now() + Duration::from_secs(10);
            while forge.try_wait().unwrap().is_none() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(20));
            }
            (std::fs::read_to_string(&args_seen).unwrap(), std::fs::read_to_string(&file_seen).ok())
        };
        // An answer: written whole, named on the command line, passed on as it came.
        let entry = |node: &str, role: &str| vec![("name".into(), format!("{node}-box")), ("node".into(), node.into()), ("role".into(), role.into())];
        *answer.lock().unwrap() = Some(Ok(vec![entry("n1", "record"), entry("n2", "recrod")]));
        let (args, seen) = run(&mut forge);
        assert_eq!(args, format!("--found|{}|", file.display()));
        let want = r#"[{"name":"n1-box","node":"n1","role":"record"},{"name":"n2-box","node":"n2","role":"recrod"}]"#;
        assert_eq!(seen.as_deref().map(|s| s.replace([' ', '\n'], "")).as_deref(), Some(want));
        assert!(!file.with_extension("json.partial").exists());
        // An empty browse is an answer too (no forge on the LAN), and is handed over as one.
        *answer.lock().unwrap() = Some(Ok(Vec::new()));
        let (args, seen) = run(&mut forge);
        assert_eq!((args.as_str(), seen.as_deref().map(str::trim)), (format!("--found|{}|", file.display()).as_str(), Some("[]")));
        // No answer to trust: nothing starts (the fleet holds it, a WouldBlock), the earlier answer
        // is gone and the reason is the refusal.
        *answer.lock().unwrap() = Some(Err("the network is marked Public".into()));
        std::fs::remove_file(&args_seen).unwrap();
        let err = forge.start().unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock);
        assert_eq!(err.to_string(), "no _ragon-forge._tcp browse to hand over: the network is marked Public");
        std::thread::sleep(Duration::from_millis(300));
        assert!(!args_seen.exists(), "a process was started");
        assert!(!file.exists(), "the earlier answer stayed behind");
        // None needed (the forge keeps its role): no flag, no file.
        std::fs::write(&file, "[]").unwrap();
        *answer.lock().unwrap() = None;
        let (args, _) = run(&mut forge);
        assert_eq!(args, "");
        assert!(!file.exists());
        assert_eq!(asked.lock().unwrap().as_slice(), ["_ragon-forge._tcp"; 4]);
        // A sidecar that does not advertise the forge is never browsed for.
        let (mut plain, _) = make_browsing(&graced(&dir, "plain", "/bin/sh", &["-c", "exit 0"]), &flag, Some((&browse, &state)));
        plain.start().unwrap();
        assert_eq!(asked.lock().unwrap().len(), 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Windows: a stop's Ctrl-Break, from a supervisor without a console (the service) and from one
    /// with its own (`server run` in a terminal). Each runs the real check in a copy of this test
    /// program started that way, which stops two sidecars one after the other and must live to say
    /// it passed (a Ctrl-Break that reached it would end it with STATUS_CONTROL_C_EXIT).
    #[cfg(windows)]
    #[test]
    fn a_stop_ends_each_sidecar_within_its_grace_with_or_without_a_console() {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        for (flags, console) in [(DETACHED_PROCESS, "0"), (CREATE_NEW_CONSOLE, "1")] {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", "sidecar_run::tests::two_stops_are_each_a_ctrl_break_the_sidecar_obeys", "--nocapture", "--test-threads=1"])
                .env("RAGON_TEST_CONSOLE", console)
                .creation_flags(flags)
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && text.contains("1 passed"), "console {console}: {:?}\n{text}", out.status);
        }
    }

    /// The sidecar of the check: this test program, asleep. A Rust program sets no Ctrl-Break
    /// handler, so Windows ends it with STATUS_CONTROL_C_EXIT, an exit code the supervisor's own
    /// kill (its Job Object ended with exit code 1) never gives.
    #[cfg(windows)]
    #[test]
    #[ignore = "the sidecar that two_stops_are_each_a_ctrl_break_the_sidecar_obeys starts"]
    fn a_minute_asleep() {
        std::thread::sleep(Duration::from_secs(60));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "run with and without a console by a_stop_ends_each_sidecar_within_its_grace_with_or_without_a_console"]
    fn two_stops_are_each_a_ctrl_break_the_sidecar_obeys() {
        use crate::core::Engine;
        const STATUS_CONTROL_C_EXIT: u32 = 0xC000_013A;
        let console = std::env::var("RAGON_TEST_CONSOLE").unwrap() == "1";
        assert_eq!(crate::process::has_console(), console, "started as the caller meant");
        let dir = std::env::temp_dir().join(format!("sidecar-grace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let me = std::env::current_exe().unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        let mut sleepers: Vec<_> = ["first", "second"]
            .iter()
            .map(|id| make(&graced(&dir, id, &me.display().to_string(), &["--ignored", "--exact", "sidecar_run::tests::a_minute_asleep"]), &flag).0)
            .collect();
        for sleeper in &mut sleepers {
            sleeper.start().unwrap();
        }
        std::thread::sleep(Duration::from_millis(1000));
        // One after the other, as a node stop and two stop requests do: the second attach (or send)
        // must work as the first did, and neither may reach this process.
        for (i, sleeper) in sleepers.iter_mut().enumerate() {
            assert_eq!(sleeper.try_wait().unwrap(), None, "sidecar {i} is up");
            let asked = Instant::now();
            Engine::ask_to_end(sleeper);
            // It ends by itself, well inside its 2 s grace, and by the Ctrl-Break: nothing kills it here.
            let code = loop {
                if let Some(code) = sleeper.try_wait().unwrap() {
                    break code;
                }
                assert!(asked.elapsed() < Duration::from_millis(1500), "sidecar {i} still running {:?} after the Ctrl-Break", asked.elapsed());
                std::thread::sleep(Duration::from_millis(50));
            };
            assert_eq!(code as u32, STATUS_CONTROL_C_EXIT, "sidecar {i} ended by the Ctrl-Break, not killed");
            sleeper.kill().unwrap();
        }
        // Still here, after both: give a late event the time to arrive, then say so.
        std::thread::sleep(Duration::from_millis(500));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_status_answer_that_drips_is_given_up_at_the_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let text = format!(r#"{{"schema": 1, "id": "slow", "program": "x", "ports": [{{"name": "http", "port": {port}}}],
            "health": {{"kind": "http", "port": "http"}}}}"#);
        let folders = Folders { install: PathBuf::from("/i"), data_root: PathBuf::from("/d"), state: PathBuf::from("/d/node") };
        let policy = Policy::parse(include_str!("../sidecars/policy.json"), "policy").unwrap();
        let plan = Descriptor::parse(&text, "slow").unwrap().plan(&policy, &Settings::default(), Tier::Large, &folders).unwrap();
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            // One byte every 100 ms for 3 s: each read is quick, the whole is not.
            for _ in 0..30 {
                if conn.write_all(b" ").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let started = Instant::now();
        assert_eq!(status_detail(&plan), None);
        assert!(started.elapsed() < DETAIL_DEADLINE + Duration::from_millis(400), "{:?}", started.elapsed());
        server.join().unwrap();
    }

    #[test]
    fn a_folder_is_private_only_when_protected_and_for_the_three() {
        let svc = "S-1-5-80-1-2-3-4-5";
        let ok = [(0u8, SID_SYSTEM.to_string()), (0, SID_ADMINISTRATORS.to_string()), (0, svc.to_string())];
        assert_eq!(dacl_is_private(true, &ok, svc), Ok(()));
        assert!(dacl_is_private(false, &ok, svc).unwrap_err().contains("inherits"));
        let mut users = ok.to_vec();
        users.push((0, "S-1-5-32-545".into()));
        assert!(dacl_is_private(true, &users, svc).unwrap_err().contains("S-1-5-32-545"));
        // A deny entry for anyone is no admission.
        let mut deny = ok.to_vec();
        deny.push((1, "S-1-1-0".into()));
        assert_eq!(dacl_is_private(true, &deny, svc), Ok(()));
        assert!(dacl_is_private(true, &ok[..2], svc).unwrap_err().contains("not admitted"));
        // Object (5), callback (9) and callback-object (11) allow entries can grant: refused, as is
        // any type the check does not read, even beside a complete set of the three.
        for kind in [5u8, 6, 9, 11, 17] {
            let mut odd = ok.to_vec();
            odd.push((kind, String::new()));
            assert!(dacl_is_private(true, &odd, svc).unwrap_err().contains(&format!("type {kind}")), "{kind}");
        }
    }

    #[test]
    fn a_sidecar_folder_is_cut_from_inheritance_and_given_to_the_service_only() {
        let args = private_dir_args(Path::new(r"C:\ProgramData\Ragon\bridge-signal"), r"NT SERVICE\ragon-node");
        assert_eq!(args[1..3], ["/inheritance:r", "/grant:r"]);
        assert_eq!(args.last().unwrap(), r"NT SERVICE\ragon-node:(OI)(CI)M");
        assert!(!args.iter().any(|a| a.contains("Users") || a.contains("S-1-5-32-545")));
    }

    /// Tracker #1520: what is in this folder decides which primary the node follows.
    #[test]
    fn only_the_service_and_administrators_may_change_the_state_folder() {
        const SERVICE: &str = "S-1-5-80-1";
        const USERS: &str = "S-1-5-32-545";
        let (full, modify, read) = (0x001f_01ff, 0x0013_01bf, 0x0012_00a9);
        let entry = |kind: u8, sid: &str, mask: u32| (kind, sid.to_string(), mask);
        let closed = vec![entry(0, SID_SYSTEM, full), entry(0, SID_ADMINISTRATORS, full), entry(0, SERVICE, modify)];
        let with = |more: (u8, String, u32)| only_the_service_writes(&[closed.clone(), vec![more]].concat(), SERVICE);
        assert_eq!(only_the_service_writes(&closed, SERVICE), Ok(()));
        assert_eq!(with(entry(0, "S-1-5-21-7-1005", read)), Ok(()), "the job account reads the status");
        assert_eq!(with(entry(1, USERS, full)), Ok(()), "a denial");
        // What ProgramData hands down: users make files (0x2) and folders (0x4), whoever does owns them.
        for mask in [0x2, 0x4, 0x40, 0x0001_0000, 0x0004_0000, 0x0008_0000, 0x1000_0000, 0x4000_0000] {
            assert!(with(entry(0, USERS, read | mask)).unwrap_err().contains(USERS), "{mask:#x}");
        }
        assert!(with(entry(0, "S-1-3-0", 0x1000_0000)).is_err(), "CREATOR OWNER");
        assert!(with(entry(9, "", 0)).is_err(), "an entry that is not read");
        assert!(only_the_service_writes(&closed[..2], SERVICE).unwrap_err().contains(SERVICE));

        // What is in it: its owner, and what its own list allows whatever the folder's says.
        let installer = "S-1-5-21-7-500";
        let trusted = [SID_SYSTEM, SID_ADMINISTRATORS, SERVICE, installer];
        let own = [entry(0, SERVICE, full)];
        for owner in trusted {
            assert_eq!(is_trusted(owner, &own, &trusted), Ok(()), "the service's own pin admits the service alone");
        }
        let refused = |owner: &str, more: (u8, String, u32)| is_trusted(owner, &[own.to_vec(), vec![more]].concat(), &trusted);
        assert!(refused("S-1-5-21-7-1001", entry(0, installer, full)).unwrap_err().contains("S-1-5-21-7-1001"));
        assert_eq!(refused(SERVICE, entry(0, USERS, read)), Ok(()));
        assert!(refused(SERVICE, entry(0, USERS, modify)).unwrap_err().contains(USERS), "its owner lets users write");
        assert!(refused(SERVICE, entry(9, "", 0)).is_err());

        // `/grant:r` for SYSTEM a second time would take its full control away.
        let args = |who: &str| state_dir_args(Path::new("s"), "a", who).iter().filter(|arg| arg.contains(who)).cloned().collect::<Vec<_>>();
        assert_eq!(args(installer), [format!("*{installer}:(OI)(CI)RX")]);
        assert_eq!(args(SID_SYSTEM), [format!("*{SID_SYSTEM}:(OI)(CI)F")]);
    }

    #[test]
    fn a_planted_pin_or_certificate_is_among_what_the_install_looks_at() {
        let dir = std::env::temp_dir().join(format!("pin-places-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(pin_places(&dir), Ok(Vec::new()), "a first install");
        // The paths of `primary_pin::path` and `cluster_certificate::directory`.
        let (settings, tls) = (dir.join(".config").join("dreamference"), dir.join(".local").join("share").join("dreamference").join("cluster-tls"));
        let files = [settings.join("primary-jwt.pub.pem"), settings.join("primary-jwt.withdrawn"), tls.join("node.pem")];
        [&settings, &tls].iter().for_each(|folder| std::fs::create_dir_all(folder).unwrap());
        files.iter().for_each(|file| std::fs::write(file, "x").unwrap());
        let places = pin_places(&dir).unwrap();
        for place in files.iter().chain([&dir, &dir.join(".config"), &settings, &dir.join(".local"), &tls]) {
            assert_eq!(places.iter().filter(|p| *p == place).count(), 1, "{}", place.display());
        }
        // A folder that cannot be listed is an error, not an empty one.
        std::fs::remove_dir_all(&tls).unwrap();
        std::fs::write(&tls, "x").unwrap();
        assert!(pin_places(&dir).unwrap_err().contains("cluster-tls"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_pin_others_could_write_is_refused_before_the_folder_is_closed() {
        const USER: &str = "S-1-5-21-7-1001";
        let dir = std::env::temp_dir().join(format!("pin-judged-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let settings = dir.join(".config").join("dreamference");
        std::fs::create_dir_all(&settings).unwrap();
        let look = |owner: &str, aces: Vec<(u8, String, u32)>| Ok(Access { owner: owner.into(), aces, file: (1, 1), content: None });
        let open = |_: &Path| look(SID_SYSTEM, vec![(0, USER.to_string(), 0x0013_01bf)]);
        let judged = |closed: bool| judge(&pin_places(&dir).unwrap(), closed.then_some(&[][..]), &[SID_SYSTEM], open);
        assert_eq!(judged(false).map(|seen| seen.len()), Ok(3), "folders that are about to be closed");
        assert!(judged(true).unwrap_err().contains(USER), "still open after that");
        let pin = settings.join("primary-jwt.pub.pem");
        std::fs::write(&pin, "x").unwrap();
        let why = judged(false).unwrap_err();
        assert!(why.contains(USER) && why.contains(&pin.display().to_string()), "{why}");
        let theirs = |_: &Path| look(USER, Vec::new());
        assert!(judge(&[dir.clone()], None, &[SID_SYSTEM], theirs).unwrap_err().contains(USER), "a folder of theirs");
        assert_eq!(judge(&[dir.clone()], Some(&[]), &[SID_SYSTEM], |_| Err("unread".into())), Err("unread".into()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// What the file system says a file is; a file written over stays the same one.
    fn identity(path: &Path) -> (u64, u64) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let data = path.symlink_metadata().unwrap();
            (data.dev(), data.ino())
        }
        #[cfg(windows)]
        {
            win::access(path).unwrap().file
        }
    }

    /// What may happen to the pin and the certificate while the install closes the folder: whoever
    /// may delete in the open folder needs no right to them, and a file may be held open for writing.
    #[test]
    fn a_pin_or_certificate_that_is_not_as_it_was_after_closing_is_refused() {
        const USER: &str = "S-1-5-21-7-1001";
        let base = std::env::temp_dir().canonicalize().unwrap().join(format!("pin-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("state");
        let (settings, tls) = (dir.join(".config").join("dreamference"), dir.join(".local").join("share").join("dreamference").join("cluster-tls"));
        let (pin, certificate) = (settings.join("primary-jwt.pub.pem"), tls.join("node.pem"));
        // Users write in the folder until it is closed; what is called `planted` is theirs.
        let closed = std::cell::Cell::new(false);
        let access = |path: &Path| {
            let owner = if path.ends_with("planted") { USER } else { SID_SYSTEM };
            let aces = if path.is_dir() && !closed.get() { vec![(0, USER.to_string(), 0x0013_01bf)] } else { Vec::new() };
            let content = path.is_file().then(|| content_of(std::fs::File::open(path).unwrap()).unwrap());
            Ok(Access { owner: owner.into(), aces, file: identity(path), content })
        };
        let install = |meanwhile: &dyn Fn()| {
            let _ = std::fs::remove_dir_all(&dir);
            closed.set(false);
            for file in [&pin, &certificate] {
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, "ours").unwrap();
            }
            close_between_looks(&dir, &[SID_SYSTEM], access, || {
                meanwhile();
                closed.set(true);
                Ok(())
            })
        };
        assert_eq!(install(&|| ()), Ok(()), "only the access list was changed, by the install");
        assert_eq!(install(&|| std::fs::write(settings.join("node.json"), "x").unwrap()), Ok(()), "new, of a trusted account");
        let refused = |what: &str, at: &Path, meanwhile: &dyn Fn()| {
            let why = install(meanwhile).expect_err(what);
            assert!(why.starts_with(&format!("{}: ", at.display())) && why.contains(what), "{what}: {why}");
        };
        refused(USER, &settings.join("planted"), &|| std::fs::write(settings.join("planted"), "x").unwrap());
        for file in [&pin, &certificate] {
            // Written over in place: as long as before, longer, and cut to nothing.
            for text in ["hers", "ours and more", ""] {
                refused("what is in it was changed", file, &|| {
                    let before = identity(file);
                    std::fs::write(file, text).unwrap();
                    assert_eq!(identity(file), before, "the same file");
                });
            }
            // Both files exist at once, so they are two, though the same is in them.
            refused("another file", file, &|| {
                std::fs::write(base.join("other"), "ours").unwrap();
                std::fs::rename(base.join("other"), file).unwrap();
            });
            refused("is gone", file, &|| std::fs::remove_file(file).unwrap());
            #[cfg(unix)]
            refused("it is a link", file, &|| {
                std::fs::rename(file, base.join("moved")).unwrap();
                std::os::unix::fs::symlink(base.join("moved"), file).unwrap();
            });
        }
        refused("is gone", &dir.join(".config"), &|| std::fs::remove_dir_all(dir.join(".config")).unwrap());
        refused("another file", &settings, &|| {
            std::fs::rename(&settings, base.join("old")).unwrap();
            std::fs::create_dir(&settings).unwrap();
            std::fs::rename(base.join("old").join("primary-jwt.pub.pem"), &pin).unwrap();
        });
        let failed = close_between_looks(&dir, &[SID_SYSTEM], access, || Err("icacls".into()));
        assert_eq!(failed, Err("icacls".into()), "a folder that could not be closed");
        std::fs::remove_dir_all(base).unwrap();
    }

    /// The same with what Windows itself says of a file.
    #[cfg(windows)]
    #[test]
    fn windows_tells_a_replaced_or_edited_file_from_the_one_before() {
        let dir = std::env::temp_dir().join(format!("pin-identity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (pin, other) = (dir.join("pin"), dir.join("other"));
        std::fs::write(&pin, "ours").unwrap();
        std::fs::write(&other, "ours").unwrap();
        let look = |path: &Path| win::access(path).unwrap();
        let (first, second) = (look(&pin), look(&other));
        assert_ne!(first.file, second.file);
        assert_eq!(first.content, second.content);
        assert_eq!(first.content, Some(content_of(&b"ours"[..]).unwrap()));
        assert_eq!(look(&dir).content, None, "a folder");
        let granted = std::process::Command::new("icacls").arg(&pin).args(["/grant", "*S-1-5-32-545:R"]).output().unwrap();
        assert!(granted.status.success());
        let listed = look(&pin);
        assert_ne!(listed.aces, first.aces);
        assert_eq!((listed.file, listed.content), (first.file, first.content), "only its access list was changed");
        for text in ["hers", ""] {
            std::fs::write(&pin, text).unwrap();
            assert_eq!(look(&pin).file, first.file, "the same file");
            assert_ne!(look(&pin).content, first.content);
        }
        std::fs::rename(&other, &pin).unwrap();
        assert_eq!((look(&pin).file, look(&pin).content), (second.file, second.content));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Tracker #1804. Closing a folder ends no handle: one opened before with the right to delete or
    /// to write still does so after the install, so the install refuses while there is one.
    #[cfg(windows)]
    #[test]
    fn a_handle_from_before_that_deletes_or_writes_is_refused_until_it_is_closed() {
        use std::os::windows::fs::OpenOptionsExt;
        const DELETE: u32 = 0x0001_0000;
        const WRITE_DATA: u32 = 0x0002; // of a folder: to add a file
        const FOLDERS_TOO: u32 = 0x0200_0000; // FILE_FLAG_BACKUP_SEMANTICS
        let dir = std::env::temp_dir().join(format!("pin-held-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let settings = dir.join(".config").join("dreamference");
        let tls = dir.join(".local").join("share").join("dreamference").join("cluster-tls");
        let (pin, certificate) = (settings.join("primary-jwt.pub.pem"), tls.join("node.pem"));
        let me = crate::windows_service::current_user_sid().unwrap();
        // The temporary folder may admit other accounts; the access lists are not what is tested here.
        std::fs::create_dir_all(&dir).unwrap();
        let own = std::process::Command::new("icacls").arg(&dir).args(["/inheritance:r", "/grant:r", &format!("*{me}:(OI)(CI)F")]).output().unwrap();
        assert!(own.status.success());
        for file in [&pin, &certificate] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "ours").unwrap();
        }
        let install = || close_and_look_alone(&dir, &[SID_SYSTEM, SID_ADMINISTRATORS, &me], || Ok(()));
        // As another program opens it: sharing everything, so nothing else shows that it is there.
        let hold = |place: &Path, right: u32| std::fs::OpenOptions::new().access_mode(right).custom_flags(FOLDERS_TOO).open(place).unwrap();
        assert_eq!(install(), Ok(()), "nobody holds anything");
        for place in [&pin, &certificate, &settings, &tls, &dir] {
            for right in [DELETE, WRITE_DATA] {
                let held = hold(place, right);
                let why = install().expect_err(&format!("{} held with {right:#x}", place.display()));
                assert!(why.starts_with(&format!("{}: ", place.display())) && why.contains("another program"), "{why}");
                drop(held);
                assert_eq!(install(), Ok(()), "{} closed again", place.display());
            }
            let reads = hold(place, 0x0001); // FILE_READ_DATA
            assert_eq!(install(), Ok(()), "{} held by a reader", place.display());
            drop(reads);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Tracker #2144. No open is refused for a handle with only the right to change the access list or
    /// the owner, so such a one from before the install has to lead to nothing that is still used.
    #[cfg(windows)]
    #[test]
    fn a_handle_from_before_that_changes_the_access_list_changes_nothing_after_the_install() {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, SetKernelObjectSecurity};
        const WRITE_DAC: u32 = 0x0004_0000;
        const WRITE_OWNER: u32 = 0x0008_0000;
        const FOLDERS_TOO: u32 = 0x0200_0000; // FILE_FLAG_BACKUP_SEMANTICS
        let dir = std::env::temp_dir().join(format!("pin-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let settings = dir.join(".config").join("dreamference");
        let tls = dir.join(".local").join("share").join("dreamference").join("cluster-tls");
        let (pin, certificate) = (settings.join("primary-jwt.pub.pem"), tls.join("node.pem"));
        let me = crate::windows_service::current_user_sid().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let own = std::process::Command::new("icacls").arg(&dir).args(["/inheritance:r", "/grant:r", &format!("*{me}:(OI)(CI)F")]).output().unwrap();
        assert!(own.status.success());
        for file in [&pin, &certificate] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "ours").unwrap();
        }
        std::fs::create_dir_all(dir.join("logs")).unwrap();
        std::fs::write(dir.join("logs").join("engine.log"), "a line").unwrap();
        let trusted = [SID_SYSTEM, SID_ADMINISTRATORS, &me];
        let install = || close_and_look_alone(&dir, &trusted, || Ok(()));
        for place in [&pin, &certificate, &settings, &tls, &dir] {
            for right in [WRITE_DAC, WRITE_OWNER] {
                let told = format!("{} held with {right:#x}", place.display());
                let held = std::fs::OpenOptions::new().access_mode(right).custom_flags(FOLDERS_TOO).open(place).unwrap();
                let before = win::access(place).unwrap();
                assert_eq!(install(), Ok(()), "{told}");
                let after = win::access(place).unwrap();
                assert_ne!(before.file, after.file, "{told}: the handle's own file or folder is still the one in use");
                assert_eq!((&before.owner, &before.aces, &before.content), (&after.owner, &after.aces, &after.content), "{told}");
                if right == WRITE_DAC {
                    let everyone: Vec<u16> = "D:P(A;;FA;;;WD)".encode_utf16().chain(Some(0)).collect();
                    let mut sd = std::ptr::null_mut();
                    // SAFETY: a NUL-terminated string and an open handle; the descriptor is freed after use.
                    unsafe {
                        assert_ne!(ConvertStringSecurityDescriptorToSecurityDescriptorW(everyone.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()), 0);
                        SetKernelObjectSecurity(held.as_raw_handle() as _, DACL_SECURITY_INFORMATION, sd);
                        LocalFree(sd as _);
                    }
                    assert_eq!(win::access(place).unwrap(), after, "{told}: everyone was admitted through it");
                }
            }
        }
        assert_eq!(std::fs::read_to_string(dir.join("logs").join("engine.log")).unwrap(), "a line", "the rest of the folder came along");
        let beside: Vec<_> = std::fs::read_dir(dir.parent().unwrap()).unwrap().flatten().map(|e| e.file_name()).filter(|n| n.to_string_lossy().starts_with(&*dir.file_name().unwrap().to_string_lossy())).collect();
        assert_eq!(beside.len(), 1, "no other folder is left: {beside:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_state_folder_or_a_pin_behind_a_link_is_refused() {
        let base = std::env::temp_dir().canonicalize().unwrap().join(format!("pin-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (real, link) = (base.join("real"), base.join("link"));
        std::fs::create_dir_all(real.join("state")).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert_eq!(no_link_in(&real.join("state")), Ok(()));
        assert_eq!(no_link_in(&real.join("not").join("made")), Ok(()));
        assert!(pin_places(&link).unwrap_err().contains("link"), "the folder itself");
        for behind in [link.clone(), link.join("state"), link.join("not made")] {
            assert!(no_link_in(&behind).unwrap_err().contains(&link.display().to_string()), "{}", behind.display());
        }
        let settings = real.join(".config").join("dreamference");
        std::fs::create_dir_all(&settings).unwrap();
        std::os::unix::fs::symlink("gone", settings.join("primary-jwt.pub.pem")).unwrap();
        assert!(pin_places(&real).unwrap_err().contains("primary-jwt.pub.pem"));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_sidecar_is_counted_with_the_processes_under_it() {
        let rows = [(10, 1), (11, 10), (12, 11), (13, 1), (14, 12), (0, 0), (15, 99)];
        assert_eq!(tree(10, &rows, |_, _| true), [10, 11, 12, 14]);
        // An orphan whose dead parent's number is reused is not taken in.
        assert_eq!(tree(10, &rows, |c, _| c != 11), [10]);
        assert_eq!(stat_parent("4711 (a (b) c) S 4700 4711 4711 0 -1"), Some(4700));
        assert_eq!(stat_parent("garbage"), None);
        if cfg!(target_os = "linux") {
            let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
            let me = std::process::id();
            assert!(tree(me, &process_parents(), |_, _| true).contains(&child.id()));
            let _ = child.kill();
            let _ = child.wait();
        }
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
        // A child that a parallel test has just forked shares the socket until it execs.
        let deadline = Instant::now() + Duration::from_secs(5);
        while check_port(port, Bind::Loopback).is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(check_port(port, Bind::Loopback), None);
    }

    #[test]
    fn a_listener_row_matches_its_port_in_network_order() {
        // dwLocalPort holds the port in network byte order in its low 16 bits.
        let rows = [(u32::from(8888u16.to_be()), 77), (u32::from(80u16.to_be()), 4)];
        assert_eq!(listener_on(&rows, 8888), Some(77));
        assert_eq!(listener_on(&rows, 80), Some(4));
        assert_eq!(listener_on(&rows, 81), None);
    }

    #[test]
    fn this_process_has_memory_and_the_machine_has_some_available() {
        if cfg!(any(windows, target_os = "linux")) {
            assert!(memory_of(std::process::id()).is_some_and(|b| b > 0));
            // Read a moment apart while other tests allocate: the tree's total is not below the
            // process's own reading by more than that drift.
            let (tree, own) = (memory_of(std::process::id()).unwrap(), process_memory(std::process::id()).unwrap());
            assert!(tree + (64 << 20) >= own, "{tree} < {own}");
            assert!(available_memory().is_some_and(|b| b > 0));
        }
    }

    #[test]
    fn a_run_with_no_sidecars_replaces_the_last_runs_status_files() {
        let state = std::env::temp_dir().join(format!("sidecar-empty-status-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&state);
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join(STATUS_LINES), "Web (web): running\n").unwrap();
        std::fs::write(state.join(STATE), "[{\"id\": \"web\"}]").unwrap();
        let fleet = build(&state, Some(&state.join("no-such-dir")), Vec::new(), None, &|_| {});
        let mut last = String::new();
        write_status(&state, &fleet, Instant::now(), &mut last);
        assert_eq!(std::fs::read_to_string(state.join(STATUS_LINES)).unwrap(), "");
        assert_eq!(std::fs::read_to_string(state.join(STATE)).unwrap().trim(), "[]");
        // Unchanged: not written again.
        std::fs::write(state.join(STATE), "touched").unwrap();
        write_status(&state, &fleet, Instant::now(), &mut last);
        assert_eq!(std::fs::read_to_string(state.join(STATE)).unwrap(), "touched");
        let _ = std::fs::remove_dir_all(&state);
    }

    #[test]
    fn the_record_carries_the_linux_keys_and_only_lan_ports_get_rules() {
        let ports = record_ports(&[("web".into(), 3100), ("forge-ssh".into(), 2222), ("other".into(), 1)]);
        assert_eq!(ports, RecordPorts { web: Some(3100), search: None, forge: None, forge_ssh: Some(2222) });
        let text = r#"{"schema": 1, "id": "forge", "program": "forgejo.exe",
            "ports": [{"name": "http", "port": 3000}, {"name": "ssh", "port": 2222, "bind": "lan", "advertise": "forge-ssh"}]}"#;
        let folders = Folders { install: PathBuf::from("/i"), data_root: PathBuf::from("/d"), state: PathBuf::from("/d/node") };
        let policy = Policy::parse(include_str!("../sidecars/policy.json"), "policy").unwrap();
        let plan = Descriptor::parse(text, "forge").unwrap().plan(&policy, &Settings::default(), Tier::Large, &folders).unwrap();
        let rules = firewall_rules(std::slice::from_ref(&plan));
        assert_eq!(rules.len(), 1);
        assert_eq!((rules[0].port_name.as_str(), rules[0].port, rules[0].program.replace('\\', "/").as_str()), ("ssh", 2222, "/i/forgejo.exe"));
        let off = Plan { enabled: false, ..plan };
        assert!(firewall_rules(&[off]).is_empty());
        // The record carries no SSH port, so clients look at 2222: moving it is refused, and the
        // same setting kept at 2222 (or moving the HTTP port the record does carry) is taken.
        let descriptor = Descriptor::parse(text, "forge").unwrap();
        let moved = Settings::parse(r#"{"forge": {"ports": {"ssh": 2223}}}"#, "s").unwrap();
        let why = descriptor.plan(&policy, &moved, Tier::Large, &folders).unwrap_err();
        assert!(why.contains("\"forge\".ports.\"ssh\" cannot move from 2222"), "{why}");
        let kept = Settings::parse(r#"{"forge": {"ports": {"ssh": 2222, "http": 3300}}}"#, "s").unwrap();
        let plan = descriptor.plan(&policy, &kept, Tier::Large, &folders).unwrap();
        assert_eq!(plan.ports.iter().map(|p| p.port).collect::<Vec<_>>(), [3300, 2222]);
        // A descriptor that declares another port for it is refused too.
        let moved_text = text.replace("\"port\": 2222", "\"port\": 2223");
        let why = Descriptor::parse(&moved_text, "forge").unwrap_err();
        assert!(why.contains("port \"ssh\" (2223) must be 2222"), "{why}");
        // A refusal over the fixed port says to free it, never to move it.
        assert!(plan.port_remedy("ssh").starts_with("free it: forge's ssh port cannot move"));
        assert_eq!(plan.port_remedy("http"), "set sidecars.json: \"forge\".ports.\"http\" to another port");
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
    fn a_stop_published_during_collection_survives_the_scan() {
        let dir = std::env::temp_dir().join(format!("sidecar-replace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let publish = |verb: &str, seconds| {
            assert_eq!(request_cli(&[verb.into(), "voice".into()], dir.clone()), 0);
            let path = dir.join(format!("sidecar-{verb}-voice"));
            let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(seconds)).unwrap();
        };

        publish("stop", 100);
        publish("start", 200);
        let first = collect_requests(&dir, || publish("stop", 300));
        let next = take_requests(&dir);
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(first, [(false, "voice".to_string()), (true, "voice".to_string())]);
        assert_eq!(next, [(false, "voice".to_string())]);
    }

    #[test]
    fn handed_over_processes_run_beside_the_descriptors_and_log_to_the_state_directory() {
        let dir = std::env::temp_dir().join(format!("sidecar-build-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = dir.join("node");
        std::fs::create_dir_all(&state).unwrap();
        let fleet = build(&state, None, vec![("night".into(), vec!["ragon".into(), "night".into()])], None, &|_| {});
        let night = fleet.member("night").unwrap();
        assert_eq!(night.plan.log_path, state.join("night.log"));
        assert_eq!(night.plan.health, Health::Process);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_confined_sidecar_is_blocked_both_ways_and_may_not_listen_on_the_lan() {
        let text = r#"{"schema": 1, "id": "netbird-server", "program": "netbird-server.exe", "network": "confined",
            "ports": [{"name": "http", "port": 3180}]}"#;
        let folders = Folders { install: PathBuf::from("/i"), data_root: PathBuf::from("/d"), state: PathBuf::from("/d/node") };
        let policy = Policy::parse(include_str!("../sidecars/policy.json"), "policy").unwrap();
        let on = Settings::parse(r#"{"netbird-server": {"enabled": true}}"#, "s").unwrap();
        let descriptor = Descriptor::parse(text, "netbird-server").unwrap();
        let program = "/i/netbird-server.exe".to_string();
        use crate::firewall::Block;
        let both = [("block-inbound", 0, Some(Block::Inbound), program.clone()), ("block-outbound", 0, Some(Block::Outbound), program)];
        // Off by default, and blocked already: its setup switches it on with no elevated step.
        for settings in [Settings::default(), on.clone()] {
            let rules = firewall_rules(&[descriptor.plan(&policy, &settings, Tier::Large, &folders).unwrap()]);
            let seen: Vec<_> = rules.iter().map(|r| (r.port_name.as_str(), r.port, r.block, r.program.replace('\\', "/"))).collect();
            assert_eq!(seen, both);
        }
        // A block wins over an allow, so a LAN port on a confined program could never be reached.
        let lan = text.replace(r#""port": 3180}"#, r#""port": 3180, "bind": "lan"}"#);
        assert!(Descriptor::parse(&lan, "x").unwrap_err().contains("confined"), "a lan port is refused");
        // An outbound sidecar (the tunnel, search) is not blocked.
        let outbound = Descriptor::parse(&text.replace("confined", "outbound"), "x").unwrap().plan(&policy, &on, Tier::Large, &folders).unwrap();
        assert!(firewall_rules(&[outbound]).iter().all(|r| r.block.is_none()));
    }

    /// `server sidecar prepare` (what `ragon update` runs with a new tree's ragon): every described
    /// sidecar's folder, a switched-off one too, for the installed service's account, then the rules;
    /// a failure is one line naming the sidecar or its rule, and nothing is applied after a folder
    /// fails.
    #[test]
    fn only_an_absent_implicit_sidecar_directory_means_no_plans() {
        let root =
            std::env::temp_dir().join(format!("sidecar-install-inventory-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (state, exe, dir) = (
            root.join("node"),
            root.join("supervisor"),
            root.join("sidecars"),
        );
        assert!(install_plans(&state, None, &exe).unwrap().is_none());
        assert!(install_plans(&state, Some(&dir), &exe).is_err());
        std::fs::create_dir_all(&dir).unwrap();
        assert!(install_plans(&state, None, &exe).is_err());
        std::fs::write(
            dir.join("policy.json"),
            include_str!("../sidecars/policy.json"),
        )
        .unwrap();
        assert!(
            install_plans(&state, None, &exe)
                .unwrap()
                .unwrap()
                .is_empty()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn managed_plans_refuse_an_unreadable_descriptor_before_preparing_its_neighbor() {
        let root = std::env::temp_dir().join(format!("sidecar-plan-read-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let descriptors = root.join("descriptors");
        std::fs::create_dir_all(descriptors.join("unreadable.json")).unwrap();
        std::fs::write(
            descriptors.join("policy.json"),
            include_str!("../sidecars/policy.json"),
        )
        .unwrap();
        std::fs::write(
            descriptors.join("standin.json"),
            r#"{"schema":1,"id":"standin","program":"standin.exe"}"#,
        )
        .unwrap();
        let state = root.join("node");
        let result = plans(&state, &descriptors);
        #[cfg(not(windows))]
        let status = prepare_cli("test-node", &state, Some(&descriptors));
        let touched = root.join("standin").exists();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(result.unwrap_err().contains("unreadable.json"));
        #[cfg(not(windows))]
        assert_ne!(status, 0);
        assert!(!touched);
    }

    #[test]
    fn prepare_makes_every_folder_then_the_rules_and_a_failure_is_one_line_naming_it() {
        let folders = Folders { install: PathBuf::from("/i"), data_root: PathBuf::from("/d"), state: PathBuf::from("/d/node") };
        let policy = Policy::parse(include_str!("../sidecars/policy.json"), "policy").unwrap();
        let plan = |text: &str, id: &str| Descriptor::parse(text, id).unwrap().plan(&policy, &Settings::default(), Tier::Large, &folders).unwrap();
        let plans = vec![
            plan(r#"{"schema": 1, "id": "netbird-server", "program": "netbird-server.exe", "network": "confined"}"#, "netbird-server"),
            plan(r#"{"schema": 1, "id": "standin", "program": "standin.exe"}"#, "standin"),
        ];
        assert!(!plans[0].enabled, "netbird-server ships off and is still prepared");
        let state = &std::env::temp_dir().join(format!("sidecar-prepare-step-{}", std::process::id()));
        let asked = std::cell::RefCell::new(Vec::new());
        let dirs = |_: &Path, p: &[Plan], account: &str, _: Reach| -> Result<Vec<OwnFolder>, String> {
            asked.borrow_mut().push(format!("{} {account}", p[0].id));
            Ok(vec![(PathBuf::from(format!("/d/{}", p[0].id)), Vec::new())])
        };
        let stopped = |_: &str| -> Result<Option<&'static str>, String> { Ok(Some("stopped")) };
        let mut applied = Vec::new();
        let lines = prepare_step("ragon-node", state, Ok(plans.clone()), |n| Ok(Some(format!(r"NT SERVICE\{n}"))), stopped, dirs, |service, rules| {
            applied = rules.iter().map(|r| format!("{service} {} {}", r.id, r.port_name)).collect();
            Ok(())
        })
        .unwrap();
        assert_eq!(*asked.borrow(), [r"netbird-server NT SERVICE\ragon-node", r"standin NT SERVICE\ragon-node"]);
        assert_eq!(applied, ["ragon-node netbird-server block-inbound", "ragon-node netbird-server block-outbound"]);
        assert_eq!(lines[0], r"sidecar folder: /d/netbird-server (SYSTEM, Administrators, NT SERVICE\ragon-node; checked)");
        assert!(lines[2].starts_with("firewall: Ragon-Node-ragon-node-SC-netbird-server-block-inbound.* ("), "{lines:?}");
        assert_eq!(lines.len(), 4);
        // The account as the service's configuration holds it.
        let local = prepare_step("ragon-node", state, Ok(plans.clone()), |_| Ok(Some("LocalSystem".into())), stopped, dirs, |_, _| Ok(())).unwrap();
        assert!(local[0].ends_with(r"(SYSTEM, Administrators, NT AUTHORITY\SYSTEM; checked)"), "{local:?}");
        let no_apply = |_: &str, _: &[crate::firewall::SidecarRule]| -> Result<(), String> { panic!("no rule may be made") };
        // Not installed: nothing is made.
        asked.borrow_mut().clear();
        let err = prepare_step("ragon-node", state, Ok(plans.clone()), |_| Ok(None), stopped, dirs, no_apply).unwrap_err();
        assert!(err.starts_with("service ragon-node is not installed: ") && err.contains("-Role node`"), "{err}");
        let named = prepare_step("my-node", state, Ok(plans.clone()), |_| Ok(None), stopped, dirs, no_apply).unwrap_err();
        assert!(named.contains("`ragon server install --name my-node -- <engine> [args...]`"), "{named}");
        assert!(asked.borrow().is_empty());
        let err = prepare_step("ragon-node", state, Ok(plans.clone()), |_| Err("OpenService ragon-node:\r\n Access is denied.".into()), stopped, dirs, no_apply).unwrap_err();
        assert_eq!(err, "service ragon-node: its account cannot be read: OpenService ragon-node: Access is denied.");
        // A folder that is not private: named by its sidecar, and no rule is made.
        let open = |_: &Path, p: &[Plan], _: &str, _: Reach| -> Result<Vec<OwnFolder>, String> {
            if p[0].id == "standin" { Err("C:\\ProgramData\\Ragon\\standin: not private:\n  it also admits S-1-1-0".into()) } else { Ok(Vec::new()) }
        };
        let err = prepare_step("ragon-node", state, Ok(plans.clone()), |_| Ok(Some("x".into())), stopped, open, no_apply).unwrap_err();
        assert_eq!(err, r"sidecar standin: its folder: C:\ProgramData\Ragon\standin: not private: it also admits S-1-1-0");
        // A rule that cannot be made: one line, the rule's name holding the sidecar's id.
        let refused = |_: &str, _: &[crate::firewall::SidecarRule]| -> Result<(), String> {
            Err("firewall rules: powershell exit code: 1: rule Ragon-Node-ragon-node-SC-netbird-server-block-inbound.0a1b2c3d not made:\r\n Access is denied.\r\n".into())
        };
        let err = prepare_step("ragon-node", state, Ok(plans), |_| Ok(Some("x".into())), stopped, dirs, refused).unwrap_err();
        assert!(!err.contains(['\n', '\r']) && err.starts_with("sidecar firewall rules: ") && err.contains("SC-netbird-server-block-inbound") && err.ends_with("Access is denied."), "{err}");
        let err = prepare_step("ragon-node", state, Err("policy.json: no budget".into()), |_| panic!("not asked"), stopped, dirs, no_apply).unwrap_err();
        assert_eq!(err, "sidecar descriptors: policy.json: no budget");
        let _ = std::fs::remove_dir_all(state);
    }

    #[test]
    fn a_service_account_is_named_as_the_lookup_takes_it() {
        assert_eq!(service_account_name("LocalSystem"), r"NT AUTHORITY\SYSTEM");
        assert_eq!(service_account_name(""), r"NT AUTHORITY\SYSTEM");
        assert_eq!(service_account_name(r".\ragon"), "ragon");
        assert_eq!(service_account_name(r"NT SERVICE\ragon-node"), r"NT SERVICE\ragon-node");
        assert_eq!(service_account_name(r"NT AUTHORITY\LocalService"), r"NT AUTHORITY\LocalService");
    }

    /// The verb itself, from the command line: the descriptors' folders are made (each sidecar's
    /// `{data_dir}` beside the state folder) and the rules shown; descriptors that cannot be read
    /// and a bad service name are refused.
    #[cfg(not(windows))]
    #[test]
    fn server_sidecar_prepare_makes_each_folder_and_refuses_what_it_cannot_read() {
        let dir = std::env::temp_dir().join(format!("sidecar-prepare-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (state, sidecars) = (dir.join("node"), dir.join("sidecars"));
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&sidecars).unwrap();
        let (state_arg, sidecars_arg) = (state.display().to_string(), sidecars.display().to_string());
        let args = |name: &str| -> Vec<String> {
            ["prepare", "--name", name, "--state-dir", &state_arg, "--sidecars-dir", &sidecars_arg].map(String::from).to_vec()
        };
        assert_eq!(request_cli(&args("ragon-node"), PathBuf::new()), 1, "no policy.json: nothing to prepare from");
        std::fs::write(sidecars.join(sidecar::POLICY_FILE), include_str!("../sidecars/policy.json")).unwrap();
        std::fs::write(sidecars.join("netbird-server.json"), r#"{"schema": 1, "id": "netbird-server", "program": "netbird-server.exe", "network": "confined"}"#).unwrap();
        std::fs::write(sidecars.join("standin.json"), r#"{"schema": 1, "id": "standin", "program": "standin.exe"}"#).unwrap();
        assert_eq!(request_cli(&args("ragon-node"), PathBuf::new()), 0);
        assert!(dir.join("netbird-server").is_dir() && dir.join("standin").is_dir());
        assert_eq!(request_cli(&args("a-SC-b"), PathBuf::new()), 2);
        assert_eq!(request_cli(&["prepare".into(), "--name".into()], PathBuf::new()), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What an update asks the new version before it stops the node: whether `prepare` would take the
    /// sidecars as they are set up. Nothing is made.
    #[test]
    fn server_sidecar_check_refuses_what_prepare_refuses_and_changes_nothing() {
        let dir = std::env::temp_dir().join(format!("sidecar-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (state, sidecars) = (dir.join("node"), dir.join("sidecars"));
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&sidecars).unwrap();
        let (state_arg, sidecars_arg) = (state.display().to_string(), sidecars.display().to_string());
        let check = |name: &str| {
            let args = ["check", "--name", name, "--state-dir", &state_arg, "--sidecars-dir", &sidecars_arg].map(String::from);
            request_cli(&args, PathBuf::new())
        };
        assert_eq!(check("ragon-node"), 1, "no policy.json");
        std::fs::write(sidecars.join(sidecar::POLICY_FILE), include_str!("../sidecars/policy.json")).unwrap();
        std::fs::write(sidecars.join("standin.json"), r#"{"schema": 1, "id": "standin", "program": "standin.exe", "ports": [{"name": "http", "port": 18431}]}"#).unwrap();
        assert_eq!(check("ragon-node"), 0, "no settings");
        let settings = dir.join(sidecar::SETTINGS_FILE);
        std::fs::write(&settings, r#"{"standin": {"ports": {"http": 18432}}}"#).unwrap();
        assert_eq!(check("ragon-node"), 0);
        std::fs::write(&settings, r#"{"standin": {"ports": {"web": 18432}}}"#).unwrap();
        assert_eq!(check("ragon-node"), 1, "a port the sidecar does not have");
        assert_eq!(check("a-SC-b"), 2);
        assert!(!dir.join("standin").exists() && std::fs::read_dir(&state).unwrap().next().is_none(), "nothing was made");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Windows does not answer for a descriptor of a revision it does not know: that is no "it inherits".
    #[cfg(windows)]
    #[test]
    fn whether_a_list_is_cut_off_is_known_or_an_error() {
        use windows_sys::Win32::Security::{SE_DACL_PROTECTED, SECURITY_DESCRIPTOR};
        // SAFETY: a zeroed descriptor is one of revision 0, without owner, group or lists.
        let mut sd: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
        let mut asked = |revision, control| {
            (sd.Revision, sd.Control) = (revision, control);
            // SAFETY: a whole descriptor that outlives the call.
            unsafe { win::is_cut_off((&mut sd as *mut SECURITY_DESCRIPTOR).cast()) }
        };
        assert!(asked(0, SE_DACL_PROTECTED).unwrap_err().contains("cannot be read"));
        assert_eq!(asked(1, SE_DACL_PROTECTED), Ok(true));
        assert_eq!(asked(1, 0), Ok(false));
    }

    /// Elevated (a box proof): the real folder step and rules for the current user as the account;
    /// a folder another account may read (an explicit Everyone entry the grant leaves in place)
    /// fails the preparation, naming the sidecar.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs an administrator: run by the box proof of `server sidecar prepare`"]
    fn prepare_on_windows_reads_each_folder_back_and_refuses_one_another_account_may_read() {
        let dir = std::env::temp_dir().join(format!("sidecar-prepare-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = dir.join("node");
        std::fs::create_dir_all(&state).unwrap();
        let service = format!("ragon-test-prep-{}", std::process::id());
        let folders = Folders { install: dir.clone(), data_root: dir.clone(), state: state.clone() };
        let policy = Policy::parse(include_str!("../sidecars/policy.json"), "policy").unwrap();
        let plans = vec![Descriptor::parse(r#"{"schema": 1, "id": "netbird-server", "program": "netbird-server.exe", "network": "confined"}"#, "netbird-server")
            .unwrap()
            .plan(&policy, &Settings::default(), Tier::Large, &folders)
            .unwrap()];
        let me = std::env::var("USERNAME").unwrap();
        let account = |_: &str| -> Result<Option<String>, String> { Ok(Some(me.clone())) };
        let stopped = |_: &str| -> Result<Option<&'static str>, String> { Ok(Some("stopped")) };
        let dirs = |state: &Path, plans: &[Plan], account: &str, reach| private_dirs(state, plans, account, reach, private_dir);
        let lines = prepare_step(&service, &state, Ok(plans.clone()), account, stopped, dirs, crate::firewall::apply_sidecars).unwrap();
        assert_eq!(lines.len(), 3, "{lines:?}");
        let everyone = std::process::Command::new("icacls").args([dir.join("netbird-server").display().to_string(), "/grant".into(), "*S-1-1-0:(R)".into()]).output().unwrap();
        assert!(everyone.status.success());
        let err = prepare_step(&service, &state, Ok(plans), account, stopped, dirs, crate::firewall::apply_sidecars).unwrap_err();
        assert!(err.starts_with("sidecar netbird-server: its folder: ") && err.contains("S-1-1-0") && !err.contains('\n'), "{err}");
        crate::firewall::apply_sidecars(&service, &[]).unwrap();
        crate::firewall::remove(&service).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real start: `build` from a sidecars folder, two sidecars with a GPU reserve and room for
    /// one; each child reports what it was handed (the GPU variable, the start mode and its
    /// `{gpu_device}` argument), and the state file says which holds the GPU.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_gpu_reserve_is_granted_while_it_fits_and_the_other_sidecar_starts_on_the_cpu() {
        let dir = std::env::temp_dir().join(format!("sidecar-gpu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (state, sidecars) = (dir.join("node"), dir.join("sidecars"));
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&sidecars).unwrap();
        std::fs::write(
            sidecars.join(sidecar::POLICY_FILE),
            r#"{"budget_mb": {"64": 8192, "128": 8192}, "gpu_budget_mb": {"64": 1280, "128": 1280},
                "default": {"share_mb": 512, "shed_rank": 5}}"#,
        )
        .unwrap();
        let seen = |id: &str| dir.join(format!("{id}.seen"));
        for id in ["voice-a", "voice-b"] {
            let script = format!("echo \"$RAGON_SIDECAR_GPU $RAGON_SIDECAR_START_MODE $1\" > {}.part && mv {0}.part {0}; exec sleep 30", seen(id).display());
            let text = format!(
                r#"{{"schema": 1, "id": "{id}", "program": "/bin/sh", "args": ["-c", {script:?}, "sh", "{{gpu_device}}"],
                   "health": {{"kind": "process"}}, "gpu": {{"vram_reserve_mb": 1280}}, "stop_grace_s": 1}}"#
            );
            std::fs::write(sidecars.join(format!("{id}.json")), text).unwrap();
        }
        let mut fleet = build(&state, Some(&sidecars), Vec::new(), None, &|line| panic!("{line}"));
        let mut now = Instant::now();
        for _ in 0..50 {
            fleet.tick(now);
            if seen("voice-a").exists() && seen("voice-b").exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            now += Duration::from_millis(100);
        }
        let mut told: Vec<String> = ["voice-a", "voice-b"].iter().map(|id| std::fs::read_to_string(seen(id)).unwrap().trim().to_string()).collect();
        told.sort();
        assert_eq!(told, ["denied always cpu", "granted always auto"]);
        fleet.tick(now);
        let mut last = String::new();
        write_status(&state, &fleet, now, &mut last);
        let cards: String = std::fs::read_to_string(state.join(STATE)).unwrap().chars().filter(|c| !c.is_whitespace()).collect();
        assert!(cards.contains("\"gpu\":\"granted\"") && cards.contains("\"gpu\":\"denied\""), "{cards}");
        fleet.stop_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `{gpu_device}` is accepted in an environment value (the descriptor page lists it for `args`
    /// and `env`), so the child must be handed it resolved, not as the literal placeholder.
    #[cfg(target_os = "linux")]
    #[test]
    fn gpu_device_is_placed_in_an_environment_value_too() {
        let dir = std::env::temp_dir().join(format!("sidecar-gpu-env-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (state, sidecars) = (dir.join("node"), dir.join("sidecars"));
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&sidecars).unwrap();
        std::fs::write(
            sidecars.join(sidecar::POLICY_FILE),
            r#"{"budget_mb": {"64": 8192, "128": 8192}, "gpu_budget_mb": {"64": 4096, "128": 4096},
                "default": {"share_mb": 512, "shed_rank": 5}}"#,
        )
        .unwrap();
        let seen = dir.join("device.seen");
        let script = format!("echo \"$DEVICE\" > {0}.part && mv {0}.part {0}; exec sleep 30", seen.display());
        let text = format!(
            r#"{{"schema": 1, "id": "voice-env", "program": "/bin/sh", "args": ["-c", {script:?}],
               "env": {{"DEVICE": "{{gpu_device}}"}},
               "health": {{"kind": "process"}}, "gpu": {{"vram_reserve_mb": 1280}}, "stop_grace_s": 1}}"#
        );
        std::fs::write(sidecars.join("voice-env.json"), text).unwrap();
        let mut fleet = build(&state, Some(&sidecars), Vec::new(), None, &|line| panic!("{line}"));
        let mut now = Instant::now();
        for _ in 0..50 {
            fleet.tick(now);
            if seen.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            now += Duration::from_millis(100);
        }
        let told = std::fs::read_to_string(&seen).unwrap_or_default().trim().to_string();
        fleet.stop_all();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(told, "auto");
    }

    use crate::fleet::{Answer, Hold};

    /// The shipped descriptors' fleet for TIER with Night Shift handed over and SETTINGS in the
    /// settings file, which the fleet reads its switch from again; and its folder, to rewrite them.
    fn shipped_fleet(tier: Tier, settings: &str) -> (Fleet, Vec<String>, PathBuf) {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("sidecars");
        let n = N.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("sidecar-shipped-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join(sidecar::SETTINGS_FILE);
        std::fs::write(&settings_path, settings).unwrap();
        let folders = Folders { install: root.clone(), data_root: root.clone(), state: root.join("node") };
        let night = |policy: &Policy, settings: &Settings| {
            vec![Descriptor::process("night", &["ragon".into(), "night".into()]).unwrap().plan(policy, settings, tier, &folders).unwrap()]
        };
        let loaded = sidecar::load_with(&shipped, &settings_path, tier, &folders, night).unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        let check: PortCheck = Arc::new(|_, _| None);
        let read: crate::fleet::SwitchOf = Arc::new(move |id: &str| sidecar::switched_on(&shipped, &settings_path, id));
        let fleet = Fleet::new(loaded.plans, |plan| make(plan, &flag), check).with_budget(tier, loaded.budget_mb).with_switch(read);
        (fleet, loaded.refused, root)
    }

    const NETBIRD_ON: &str = r#"{"netbird-server": {"enabled": true}, "netbird-tunnel": {"enabled": true}, "netbird": {"enabled": true}}"#;

    #[test]
    fn remote_setup_switches_the_shipped_netbird_sidecars_on_where_the_budget_has_room() {
        // 128 GB: room for all three beside every shipped sidecar.
        let (mut fleet, refused, root) = shipped_fleet(Tier::Large, "{}");
        assert!(refused.is_empty(), "{refused:?}");
        for id in ["netbird-tunnel", "netbird", "netbird-server"] {
            assert_eq!(fleet.request_start(id), Answer::Refused(format!("{id} is switched off in the settings")));
        }
        std::fs::write(root.join(sidecar::SETTINGS_FILE), NETBIRD_ON).unwrap();
        for id in ["netbird-tunnel", "netbird", "netbird-server"] {
            assert_eq!(fleet.request_start(id), Answer::Done, "{id}");
        }
        let _ = std::fs::remove_dir_all(&root);
        // 64 GB: the shipped shares fill the tier's 6144 MB but for 256 MB (Night Shift included),
        // so the two small ones fit and netbird-server's 512 MB is refused with the budget line.
        let (mut fleet, refused, root) = shipped_fleet(Tier::Small, "{}");
        assert!(refused.is_empty(), "{refused:?}");
        std::fs::write(root.join(sidecar::SETTINGS_FILE), NETBIRD_ON).unwrap();
        assert_eq!(fleet.request_start("netbird-tunnel"), Answer::Done);
        assert_eq!(fleet.request_start("netbird"), Answer::Done);
        assert_eq!(
            fleet.request_start("netbird-server"),
            Answer::Refused("netbird-server: not started: with its 512 MB share the sidecars would exceed the 64 GB tier's 6144 MB".into())
        );
        assert_eq!(fleet.member("netbird-server").unwrap().hold(), &Hold::Off);
        for id in ["image-search", "voice"] {
            assert_eq!(fleet.member(id).unwrap().hold(), &Hold::Demand, "{id}: nothing dropped to make room");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_restart_with_netbird_switched_on_drops_the_on_demand_sidecars_on_64_gb() {
        // What the refusal above leaves for the node's next start: the settings still say on, and
        // the start's budget fit drops the lowest shed ranks to make room.
        let (fleet, refused, root) = shipped_fleet(Tier::Small, NETBIRD_ON);
        assert_eq!(
            refused,
            [
                "image-search: not started: with its 1536 MB share the sidecars would exceed the 64 GB tier's 6144 MB",
                "voice: not started: with its 1536 MB share the sidecars would exceed the 64 GB tier's 6144 MB",
            ]
        );
        assert!(fleet.member("netbird-server").is_some_and(|m| m.plan.enabled));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_switch_is_all_a_start_takes_from_the_settings_a_port_or_share_waits_for_the_next_start() {
        let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("sidecars");
        let root = std::env::temp_dir().join(format!("sidecar-switch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = root.join("node");
        std::fs::create_dir_all(&state).unwrap();
        let settings = root.join(sidecar::SETTINGS_FILE);
        let said = std::cell::RefCell::new(Vec::new());
        let mut fleet = build(&state, Some(&shipped), Vec::new(), None, &|line| said.borrow_mut().push(line.to_string()));
        let built = fleet.member("netbird").unwrap().plan.clone();
        assert!(!built.enabled);
        // `remote setup` switches it on; a port and a share chosen as well wait for the next start.
        std::fs::write(&settings, r#"{"netbird": {"enabled": true, "ports": {"status": 33446}, "share_mb": 128}}"#).unwrap();
        assert_eq!(sidecar::switched_on(&shipped, &settings, "netbird"), Ok(true));
        assert_eq!(fleet.request_start("netbird"), Answer::Done);
        let m = fleet.member("netbird").unwrap();
        assert!(m.plan.enabled && m.hold() == &Hold::None, "{:?}", m.hold());
        assert_eq!((m.plan.ports.clone(), m.plan.share_bytes), (built.ports.clone(), built.share_bytes));
        // `remote remove` switches it off; no "enabled" at all is the policy's off.
        std::fs::write(&settings, r#"{"netbird": {"ports": {"status": 33446}}}"#).unwrap();
        assert_eq!(fleet.request_stop("netbird"), Answer::Done);
        assert_eq!(fleet.member("netbird").unwrap().hold(), &Hold::Off);
        assert_eq!(fleet.request_start("netbird"), Answer::Refused("netbird is switched off in the settings".into()));
        std::fs::write(&settings, "{not json").unwrap();
        assert!(sidecar::switched_on(&shipped, &settings, "netbird").is_err());
        assert!(matches!(fleet.request_start("netbird"), Answer::Refused(why) if why.contains("could not be read again")));
        fleet.stop_all();
        assert!(said.borrow().is_empty(), "{:?}", said.borrow());
        let _ = std::fs::remove_dir_all(&root);
    }
}
