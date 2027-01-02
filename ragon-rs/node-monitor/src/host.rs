//! The only way the probes reach the machine: a file read, a command, a loopback HTTP GET and
//! `statvfs`. Tests implement `Host` with recorded bodies (`crate::fake`).

use crate::backup::Source;
use crate::child_probe::{self, ProbeChild};
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
#[cfg(target_os = "linux")]
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// One HTTP answer from a loopback port.
#[derive(Clone, Debug, PartialEq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
    pub elapsed: Duration,
}

/// A model-port answer with the identity asserted by the responding gate.
pub struct ModelResponse {
    pub node_id: Option<String>,
    pub response: HttpResponse,
}

/// What a command printed.
#[derive(Clone, Debug, PartialEq)]
pub struct CmdOutput {
    pub success: bool,
    pub stdout: String,
}

/// What `statvfs` reports for a path. `avail` is `f_bavail`: what an unprivileged user can write.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct FsStat {
    pub fs_id: u64,
    pub total: u64,
    pub avail: u64,
}

/// What a path's metadata says: names, sizes and times only (§5.1 never opens a backup).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathStat {
    pub is_dir: bool,
    pub size: u64,
    /// Modification time, seconds since the Unix epoch.
    pub mtime: u64,
}

pub type BackupEntries<'a> = Box<dyn Iterator<Item = io::Result<String>> + 'a>;

/// A backup destination pinned inside its classified mount. Paths are relative to the destination.
pub trait BackupTree {
    fn stat(&self, path: &str) -> io::Result<Option<PathStat>>;
    fn entries(&self, path: &str) -> io::Result<BackupEntries<'_>>;
    fn available(&self) -> io::Result<u64>;
}

pub trait Host {
    fn read_file(&self, path: &str) -> io::Result<String>;
    fn read_regular_file(&self, path: &str, max_bytes: usize) -> io::Result<String>;
    fn run(&self, program: &str, args: &[&str], timeout: Duration) -> io::Result<CmdOutput>;
    /// A GET on `127.0.0.1:port`. There is no way to name another host.
    fn http_get(&self, port: u16, path: &str, timeout: Duration) -> io::Result<HttpResponse>;
    /// A JSON POST on `127.0.0.1:port` (the liveness completion, §3.3).
    fn http_post(
        &self,
        _port: u16,
        _path: &str,
        _body: &str,
        _timeout: Duration,
    ) -> io::Result<HttpResponse> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn statvfs(&self, path: &str) -> io::Result<FsStat>;
    fn home(&self) -> Option<String>;
    fn env(&self, _name: &str) -> Option<String> {
        None
    }
    /// The first `n` bytes of a file and the file's size.
    fn read_head(&self, path: &str, n: usize) -> io::Result<(Vec<u8>, u64)>;
    /// The names (not paths) in a directory, sorted.
    fn list_dir(&self, path: &str) -> io::Result<Vec<String>>;
    fn open_backup_tree(&self, mount: &str, path: &str) -> io::Result<Box<dyn BackupTree + '_>>;
    /// Starts one worker for the destinations assigned to this mount.
    fn start_backup_probe(
        &self,
        _mount: &str,
        _sources: &[Source],
    ) -> io::Result<Box<dyn ProbeChild>> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// Seconds since the Unix epoch.
    fn now_unix(&self) -> u64;
    /// Whether a kernel PSI trigger can be armed on /proc/pressure/memory (§3.5).
    fn psi_trigger_armable(&self) -> io::Result<()>;
    /// Replaces a file inside the monitor's own state folder (the only write a probe may make).
    fn write_file(&self, _path: &str, _text: &str) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

fn request(
    port: u16,
    method: &str,
    path: &str,
    body: &str,
    timeout: Duration,
) -> io::Result<HttpResponse> {
    let start = Instant::now();
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let extra = if method == "POST" {
        format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        )
    } else {
        String::new()
    };
    write!(
        stream,
        "{method} {path} HTTP/1.0\r\nHost: 127.0.0.1\r\n{extra}Connection: close\r\n\r\n{body}"
    )?;
    let mut raw = Vec::new();
    stream.take(4 << 20).read_to_end(&mut raw)?;
    parse_http_response(&raw, start.elapsed())
}

pub(crate) fn time_left(deadline: Instant) -> io::Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(remaining)
}

fn model_response(raw: &[u8], elapsed: Duration) -> io::Result<ModelResponse> {
    let response = parse_http_response(raw, elapsed)?;
    let head = String::from_utf8_lossy(raw);
    let mut ids = head
        .split("\r\n")
        .skip(1)
        .take_while(|line| !line.is_empty())
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("x-ragon-node-id")
                .then(|| value.trim())
        });
    let node_id = ids
        .next()
        .filter(|_| ids.next().is_none())
        .map(str::to_owned);
    Ok(ModelResponse { node_id, response })
}

/// Splits a raw HTTP/1.0 answer into its status and body.
pub fn parse_http_response(raw: &[u8], elapsed: Duration) -> io::Result<HttpResponse> {
    let text = String::from_utf8_lossy(raw);
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no header end"))?;
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no status line"))?;
    Ok(HttpResponse {
        status,
        body: body.to_string(),
        elapsed,
    })
}

#[cfg(any(target_os = "linux", test))]
fn model_route_device(address: SocketAddr, routes: &str) -> Option<String> {
    let overlay = match address.ip() {
        std::net::IpAddr::V4(ip) => {
            let [first, second, ..] = ip.octets();
            let overlay = first == 100 && (64..128).contains(&second);
            if !(overlay || ip.is_private() || ip.is_link_local()) {
                return None;
            }
            overlay
        }
        std::net::IpAddr::V6(ip) => {
            if !(ip.is_unique_local() || ip.is_unicast_link_local()) {
                return None;
            }
            false
        }
    };
    if address.port() == 0 {
        return None;
    }
    let routes: Vec<serde_json::Value> = serde_json::from_str(routes).ok()?;
    let [route] = routes.as_slice() else {
        return None;
    };
    let dev = route.get("dev")?.as_str()?;
    let destination = route.get("dst")?.as_str()?;
    if dev.is_empty()
        || dev == "lo"
        || (dev == "wt0") != overlay
        || destination == "default"
        || destination.ends_with("/0")
        || route.get("type").is_some_and(|kind| kind != "unicast")
        || [
            "gateway",
            "via",
            "multipath",
            "nexthops",
            "nhid",
            "encap",
            "newdst",
        ]
        .iter()
        .any(|key| route.get(key).is_some())
    {
        return None;
    }
    Some(dev.to_owned())
}

#[cfg(target_os = "linux")]
fn scope_interface(address: SocketAddr) -> io::Result<Option<String>> {
    let SocketAddr::V6(address) = address else {
        return Ok(None);
    };
    if address.ip().is_unicast_link_local() != (address.scope_id() != 0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if address.scope_id() == 0 {
        return Ok(None);
    }
    let mut name = [0; libc::IF_NAMESIZE];
    // The kernel writes at most IF_NAMESIZE bytes, including the terminating NUL.
    if unsafe { libc::if_indextoname(address.scope_id(), name.as_mut_ptr()) }.is_null() {
        return Err(io::Error::last_os_error());
    }
    let name = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) };
    Ok(Some(name.to_str().map_err(io::Error::other)?.to_owned()))
}

/// The real machine. `root` is prefixed to every file read, so `--proc-root` can point at a copy.
pub struct RealHost {
    pub root: PathBuf,
    probe_exe: Option<PathBuf>,
    blocked_disk_probes: Mutex<Vec<(String, Child)>>,
}

impl RealHost {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            probe_exe: None,
            blocked_disk_probes: Mutex::default(),
        }
    }

    /// Use the built monitor binary when the current executable is a test harness.
    #[doc(hidden)]
    pub fn with_backup_probe_exe(mut self, executable: PathBuf) -> Self {
        self.probe_exe = Some(executable);
        self
    }
}

impl RealHost {
    #[cfg(unix)]
    pub(crate) fn run_model_resolver(
        &self,
        program: &str,
        args: &[&str],
        timeout: Duration,
    ) -> io::Result<CmdOutput> {
        use std::os::fd::AsRawFd;

        const MAX_OUTPUT: usize = 16 * 1024;
        let deadline = Instant::now() + timeout;
        let mut child = ragon_safegit::programs::given(program)?
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdout = child.stdout.take().expect("resolver stdout is piped");
        let result = (|| {
            // Drain while the resolver is running, even if its answer exceeds the pipe buffer.
            let fd = stdout.as_raw_fd();
            if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } == -1 {
                return Err(io::Error::last_os_error());
            }
            let mut raw = Vec::new();
            let mut buffer = [0; 4096];
            loop {
                let left = time_left(deadline)?;
                match stdout.read(&mut buffer) {
                    Ok(0) => {
                        if let Some(status) = child.try_wait()? {
                            return Ok(CmdOutput {
                                success: status.success(),
                                stdout: String::from_utf8(raw).map_err(io::Error::other)?,
                            });
                        }
                    }
                    Ok(read) if raw.len() + read <= MAX_OUTPUT => {
                        raw.extend_from_slice(&buffer[..read]);
                        continue;
                    }
                    Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) => {}
                    Err(error) => return Err(error),
                }
                std::thread::sleep(left.min(Duration::from_millis(10)));
            }
        })();
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    }

    #[cfg(not(unix))]
    #[allow(dead_code)]
    pub(crate) fn run_model_resolver(
        &self,
        program: &str,
        args: &[&str],
        timeout: Duration,
    ) -> io::Result<CmdOutput> {
        use std::sync::{Arc, Mutex};

        const MAX_OUTPUT: usize = 16 * 1024;
        let deadline = Instant::now() + timeout;
        let mut child = ragon_safegit::programs::given(program)?
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdout = child.stdout.take().expect("resolver stdout is piped");
        let shared: Arc<Mutex<(Vec<u8>, Option<io::Error>)>> =
            Arc::new(Mutex::new((Vec::new(), None)));
        let writer = Arc::clone(&shared);
        let reader = std::thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            loop {
                match stdout.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => {
                        let mut guard = writer.lock().unwrap_or_else(|e| e.into_inner());
                        if guard.0.len() <= MAX_OUTPUT {
                            let keep = read.min(MAX_OUTPUT + 1 - guard.0.len());
                            guard.0.extend_from_slice(&buffer[..keep]);
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        writer.lock().unwrap_or_else(|p| p.into_inner()).1 = Some(e);
                        break;
                    }
                }
            }
        });
        let result = (|| {
            loop {
                let left = time_left(deadline)?;
                {
                    let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(err) = guard.1.take() {
                        return Err(err);
                    }
                    if guard.0.len() > MAX_OUTPUT {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                }
                if let Some(status) = child.try_wait()? {
                    let _ = reader.join();
                    let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(err) = guard.1.take() {
                        return Err(err);
                    }
                    if guard.0.len() > MAX_OUTPUT {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    let raw = std::mem::take(&mut guard.0);
                    return Ok(CmdOutput {
                        success: status.success(),
                        stdout: String::from_utf8(raw).map_err(io::Error::other)?,
                    });
                }
                std::thread::sleep(left.min(Duration::from_millis(10)));
            }
        })();
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    }

    pub(crate) fn model_get(
        &self,
        address: SocketAddr,
        path: &str,
        timeout: Duration,
    ) -> io::Result<ModelResponse> {
        let start = Instant::now();
        let deadline = start + timeout;
        let mut stream = self.connect_model(address, deadline)?;
        let request =
            format!("GET {path} HTTP/1.0\r\nHost: {address}\r\nConnection: close\r\n\r\n");
        let mut pending = request.as_bytes();
        while !pending.is_empty() {
            stream.set_write_timeout(Some(time_left(deadline)?))?;
            let written = stream.write(pending)?;
            if written == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            pending = &pending[written..];
        }

        // Recompute the timeout on each read so a trickling response cannot extend the budget.
        let mut raw = Vec::new();
        let mut buffer = [0; 8192];
        loop {
            stream.set_read_timeout(Some(time_left(deadline)?))?;
            let read = stream.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            if raw.len() + read > 128 << 10 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            raw.extend_from_slice(&buffer[..read]);
        }
        model_response(&raw, start.elapsed())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn connect_model(
        &self,
        address: SocketAddr,
        deadline: Instant,
    ) -> io::Result<TcpStream> {
        let ip = address.ip().to_string();
        let interface = scope_interface(address)?;
        let mut args = vec!["-j", "route", "get", "fibmatch", &ip];
        if let Some(interface) = &interface {
            args.extend(["oif", interface]);
        }
        let route = self.run(
            "ip",
            &args,
            time_left(deadline)?.min(Duration::from_millis(500)),
        )?;
        let dev = route
            .success
            .then(|| model_route_device(address, &route.stdout))
            .flatten()
            .filter(|dev| interface.as_ref().is_none_or(|interface| dev == interface))
            .ok_or(io::ErrorKind::PermissionDenied)?;
        let socket = socket2::Socket::new(
            socket2::Domain::for_address(address),
            socket2::Type::STREAM,
            Some(socket2::Protocol::TCP),
        )?;
        socket.bind_device(Some(dev.as_bytes()))?;
        if dev != "wt0" {
            use std::os::fd::AsRawFd;
            let on: libc::c_int = 1;
            // Keep the LAN connection on-link even if its route changes after the check.
            if unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_DONTROUTE,
                    (&on as *const libc::c_int).cast(),
                    std::mem::size_of_val(&on) as libc::socklen_t,
                )
            } != 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        socket.connect_timeout(&address.into(), time_left(deadline)?)?;
        Ok(socket.into())
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn connect_model(
        &self,
        _address: SocketAddr,
        _deadline: Instant,
    ) -> io::Result<TcpStream> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

impl Host for RealHost {
    fn start_backup_probe(
        &self,
        mount: &str,
        sources: &[Source],
    ) -> io::Result<Box<dyn ProbeChild>> {
        let executable = match &self.probe_exe {
            Some(executable) => executable.clone(),
            None => std::env::current_exe()?,
        };
        child_probe::spawn(&executable, &self.root, mount, sources)
    }

    fn read_file(&self, path: &str) -> io::Result<String> {
        std::fs::read_to_string(self.root.join(path.trim_start_matches('/')))
    }

    fn read_regular_file(&self, path: &str, max_bytes: usize) -> io::Result<String> {
        let target = self.root.join(path.trim_start_matches('/'));
        #[cfg(unix)]
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(&target)?;
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            let sym = std::fs::symlink_metadata(&target)?;
            if sym.file_type().is_symlink() || !sym.is_file() || sym.len() > max_bytes as u64 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            File::options()
                .read(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&target)?
        };
        #[cfg(all(not(unix), not(windows)))]
        let file = {
            let sym = std::fs::symlink_metadata(&target)?;
            if sym.file_type().is_symlink() || !sym.is_file() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            File::open(&target)?
        };
        let metadata = file.metadata()?;
        if metadata.file_type().is_symlink()
            || !metadata.is_file()
            || metadata.len() > max_bytes as u64
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut contents = String::new();
        file.take((max_bytes as u64).saturating_add(1))
            .read_to_string(&mut contents)?;
        if contents.len() > max_bytes {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(contents)
    }

    fn run(&self, program: &str, args: &[&str], timeout: Duration) -> io::Result<CmdOutput> {
        let mut child = ragon_safegit::programs::given(program)?
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let start = Instant::now();
        loop {
            if let Some(status) = child.try_wait()? {
                let mut stdout = String::new();
                if let Some(mut pipe) = child.stdout.take() {
                    pipe.read_to_string(&mut stdout)?;
                }
                return Ok(CmdOutput {
                    success: status.success(),
                    stdout,
                });
            }
            if start.elapsed() >= timeout {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(io::ErrorKind::TimedOut, "command timed out"));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn http_get(&self, port: u16, path: &str, timeout: Duration) -> io::Result<HttpResponse> {
        request(port, "GET", path, "", timeout)
    }

    fn http_post(
        &self,
        port: u16,
        path: &str,
        body: &str,
        timeout: Duration,
    ) -> io::Result<HttpResponse> {
        request(port, "POST", path, body, timeout)
    }

    fn statvfs(&self, path: &str) -> io::Result<FsStat> {
        let mut blocked = self
            .blocked_disk_probes
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        blocked.retain_mut(|(_, child)| !matches!(child.try_wait(), Ok(Some(_))));
        if blocked.len() >= MAX_BLOCKED_DISK_PROBES || blocked.iter().any(|(name, _)| name == path)
        {
            return Err(io::ErrorKind::TimedOut.into());
        }

        let executable = match &self.probe_exe {
            Some(executable) => executable.clone(),
            None => std::env::current_exe()?,
        };
        let mut child = Command::new(executable)
            .arg(DISK_PROBE_COMMAND)
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let deadline = Instant::now() + DISK_PROBE_TIMEOUT;
        let error = loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => {
                    let output = child
                        .stdout
                        .take()
                        .ok_or_else(|| io::Error::other("missing disk probe output"))?;
                    // The worker writes one small reply and never starts any descendants.
                    let result: Result<FsStat, i32> = serde_json::from_reader(output.take(256))?;
                    return result.map_err(|code| {
                        if code == 0 {
                            io::Error::other("disk probe failed")
                        } else {
                            io::Error::from_raw_os_error(code)
                        }
                    });
                }
                Ok(Some(_)) => return Err(io::Error::other("disk probe exited unsuccessfully")),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Ok(None) => break io::ErrorKind::TimedOut.into(),
                Err(error) => break error,
            }
        };
        // A task stuck in a filesystem syscall may survive even a kill until the mount responds.
        let _ = child.kill();
        blocked.push((path.to_owned(), child));
        Err(error)
    }

    fn home(&self) -> Option<String> {
        ragon_node_locator::home_dir()?
            .into_os_string()
            .into_string()
            .ok()
    }

    fn env(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    #[cfg(target_os = "linux")]
    fn open_backup_tree(&self, mount: &str, path: &str) -> io::Result<Box<dyn BackupTree + '_>> {
        let relative = Path::new(path)
            .strip_prefix(mount)
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        let anchor = backup_open(libc::AT_FDCWD, Path::new(mount), libc::O_DIRECTORY, 0)?;
        let dir = backup_open(
            anchor.as_raw_fd(),
            relative,
            libc::O_DIRECTORY,
            libc::RESOLVE_BENEATH | libc::RESOLVE_NO_XDEV,
        )?;
        Ok(Box::new(RealBackupTree(dir)))
    }

    #[cfg(not(target_os = "linux"))]
    fn open_backup_tree(&self, mount: &str, path: &str) -> io::Result<Box<dyn BackupTree + '_>> {
        let target = Path::new(path);
        let (anchor, relative) = if let Ok(rel) = target.strip_prefix(mount) {
            (PathBuf::from(mount), rel.to_path_buf())
        } else if mount == "/" && target.is_absolute() {
            let mut comps = target.components();
            let mut root = PathBuf::new();
            while let Some(c) = comps.next() {
                match c {
                    std::path::Component::Prefix(_) | std::path::Component::RootDir => {
                        root.push(c.as_os_str());
                        if matches!(c, std::path::Component::RootDir) {
                            break;
                        }
                    }
                    _ => return Err(io::ErrorKind::InvalidInput.into()),
                }
            }
            (root, comps.as_path().to_path_buf())
        } else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let pinned = resolve_no_symlink_parents(&anchor, &relative)?;
        let meta = std::fs::symlink_metadata(&pinned)?;
        if meta.file_type().is_symlink() {
            return Err(io::Error::from_raw_os_error(libc::ELOOP));
        }
        if !meta.is_dir() {
            return Err(io::Error::from_raw_os_error(libc::ENOTDIR));
        }
        Ok(Box::new(PortableBackupTree {
            host: self,
            root: pinned,
        }))
    }

    fn read_head(&self, path: &str, n: usize) -> io::Result<(Vec<u8>, u64)> {
        let file = std::fs::File::open(path)?;
        let size = file.metadata()?.len();
        let mut buf = Vec::new();
        file.take(n as u64).read_to_end(&mut buf)?;
        Ok((buf, size))
    }

    fn list_dir(&self, path: &str) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(path)? {
            if let Ok(name) = entry?.file_name().into_string() {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    fn now_unix(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }

    fn write_file(&self, path: &str, text: &str) -> io::Result<()> {
        let target = self.root.join(path.trim_start_matches('/'));
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Written beside and renamed, so a crash never leaves half a file.
        let partial = target.with_extension("partial");
        std::fs::write(&partial, text)?;
        std::fs::rename(partial, target)
    }

    fn psi_trigger_armable(&self) -> io::Result<()> {
        let path = self.root.join("proc/pressure/memory");
        crate::psi_trigger::PsiTrigger::arm(&path).map(|_| ())
    }
}

pub const DISK_PROBE_COMMAND: &str = "__disk-probe";
const DISK_PROBE_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_BLOCKED_DISK_PROBES: usize = 16;

pub fn disk_probe_worker(mut args: impl Iterator<Item = std::ffi::OsString>) -> io::Result<()> {
    let path = args.next().ok_or(io::ErrorKind::InvalidInput)?;
    let path = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    if args.next().is_some() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let result = native_statvfs(path).map_err(|error| error.raw_os_error().unwrap_or(0));
    serde_json::to_writer(io::stdout().lock(), &result)?;
    Ok(())
}

#[cfg(unix)]
fn native_statvfs(path: &str) -> io::Result<FsStat> {
    let c_path = std::ffi::CString::new(path)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "nul in path"))?;
    // SAFETY: `c_path` is a valid C string and `stat` is a zeroed plain-data struct that
    // statvfs fills in; the result is read only when the call returns 0.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let block = stat.f_frsize as u64;
    let meta = std::fs::metadata(path)?;
    use std::os::unix::fs::MetadataExt;
    Ok(FsStat {
        fs_id: meta.dev(),
        total: stat.f_blocks as u64 * block,
        avail: stat.f_bavail as u64 * block,
    })
}

#[cfg(windows)]
fn native_statvfs(path: &str) -> io::Result<FsStat> {
    windows_statvfs(Path::new(path))
}

#[cfg(all(not(unix), not(windows)))]
fn native_statvfs(_path: &str) -> io::Result<FsStat> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn run_shell(script: &str, timeout: Duration) -> io::Result<CmdOutput> {
        RealHost::new("/".into()).run("sh", &["-c", script], timeout)
    }

    #[test]
    #[cfg(unix)]
    fn command_drains_large_stdout() {
        let start = Instant::now();
        let output = run_shell("exec head -c 200000 /dev/zero", Duration::from_secs(2)).unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(output.success);
        assert_eq!(output.stdout.as_bytes(), vec![0; 200_000]);
    }

    #[test]
    #[cfg(unix)]
    fn command_reports_output_limit_before_deadline() {
        let start = Instant::now();
        let error = run_shell("exec yes", Duration::from_secs(2)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("output limit"), "{error}");
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    #[cfg(unix)]
    fn command_reports_deadline_for_a_slow_writer() {
        let error = run_shell(
            "printf still-running; exec sleep 3",
            Duration::from_millis(100),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(error.to_string().contains("timed out"), "{error}");
    }

    #[test]
    #[cfg(unix)]
    fn command_deadline_includes_pipe_inherited_by_grandchild() {
        let start = Instant::now();
        let result = run_shell("sleep 2 &", Duration::from_millis(150));
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    #[cfg(unix)]
    fn command_preserves_invalid_utf8_error() {
        let error = run_shell(r"printf '\377'", Duration::from_secs(2)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    #[cfg(unix)]
    fn resolver_reports_its_smaller_output_limit() {
        let host = RealHost::new("/".into());
        let error = host
            .run_model_resolver("yes", &[], Duration::from_secs(2))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("output limit"), "{error}");
    }

    #[test]
    #[cfg(unix)]
    fn disk_probe_reports_output_limit_before_deadline() {
        use std::os::unix::fs::PermissionsExt;

        let fixture = tempfile::tempdir().unwrap();
        let executable = fixture.path().join("monitor");
        std::fs::write(&executable, "#!/bin/sh\nexec yes\n").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let host = RealHost::new(fixture.path().into()).with_backup_probe_exe(executable);
        let error = host.statvfs("/").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("output limit"), "{error}");
    }

    #[test]
    #[cfg(unix)]
    fn a_stalled_volume_does_not_block_other_disk_reads() {
        use std::os::unix::fs::PermissionsExt;

        let fixture = tempfile::tempdir().unwrap();
        let executable = fixture.path().join("monitor");
        std::fs::write(
            &executable,
            r#"#!/bin/sh
case "$2" in
    */stalled) exec sleep 30 ;;
    *) printf '%s\n' '{"Ok":{"fs_id":1,"total":100,"avail":80}}' ;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let host = RealHost::new(fixture.path().into()).with_backup_probe_exe(executable);
        let stalled = fixture.path().join("stalled");
        std::fs::create_dir(&stalled).unwrap();

        let started = Instant::now();
        let result = host.statvfs(stalled.to_str().unwrap());
        assert_eq!(
            result.map_err(|error| error.kind()),
            Err(io::ErrorKind::TimedOut)
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(
            host.statvfs(fixture.path().to_str().unwrap())
                .unwrap()
                .avail,
            80
        );
    }

    #[test]
    fn model_identity_only_comes_from_one_response_header() {
        for (raw, expected) in [
            (
                "HTTP/1.1 200 OK\r\nx-rAgon-Node-ID: node-a\r\n\r\n{}",
                Some("node-a"),
            ),
            ("HTTP/1.1 200 OK\r\n\r\nx-ragon-node-id: node-a", None),
            (
                "HTTP/1.1 200 OK\r\nx-ragon-node-id: node-a\r\nx-ragon-node-id: node-b\r\n\r\n{}",
                None,
            ),
        ] {
            let model = model_response(raw.as_bytes(), Duration::ZERO).unwrap();
            assert_eq!(model.node_id.as_deref(), expected);
        }
    }

    #[test]
    fn model_routes_require_the_local_link_or_overlay_device() {
        let lan = SocketAddr::from((Ipv4Addr::new(192, 168, 1, 12), 9002));
        let overlay = SocketAddr::from((Ipv4Addr::new(100, 72, 0, 12), 8000));
        let external = SocketAddr::from((Ipv4Addr::new(203, 0, 113, 12), 8000));
        let route = |ip: SocketAddr, dev: &str| {
            serde_json::json!([{"dst": ip.ip().to_string(), "dev": dev}]).to_string()
        };
        assert_eq!(
            model_route_device(lan, &route(lan, "lan0")).as_deref(),
            Some("lan0")
        );
        assert_eq!(
            model_route_device(overlay, &route(overlay, "wt0")).as_deref(),
            Some("wt0")
        );
        assert_eq!(model_route_device(overlay, &route(overlay, "lan0")), None);
        assert_eq!(model_route_device(external, &route(external, "lan0")), None);
        assert_eq!(model_route_device(lan, &route(lan, "wt0")), None);
        assert_eq!(
            model_route_device(lan, r#"[{"dst":"default","dev":"lan0"}]"#),
            None
        );
        let via =
            serde_json::json!([{"dst": lan.ip().to_string(), "dev": "lan0", "gateway": "peer"}]);
        assert_eq!(model_route_device(lan, &via.to_string()), None);
    }

    #[test]
    fn splits_status_and_body() {
        let raw = b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\n\r\nhello";
        let r = parse_http_response(raw, Duration::from_millis(3)).unwrap();
        assert_eq!((r.status, r.body.as_str()), (200, "hello"));
    }

    #[test]
    fn refuses_a_truncated_answer() {
        assert!(parse_http_response(b"HTTP/1.0 200 OK\r\n", Duration::ZERO).is_err());
        assert!(parse_http_response(b"garbage\r\n\r\n", Duration::ZERO).is_err());
    }

    #[cfg(unix)]
    fn resolver(args: &[&str], ms: u64) -> io::Result<CmdOutput> {
        RealHost::new(PathBuf::from("/")).run_model_resolver("sh", args, Duration::from_millis(ms))
    }

    #[cfg(unix)]
    #[test]
    fn model_resolver_returns_output_and_exit_status() {
        let ok = resolver(&["-c", "printf hello"], 5000).unwrap();
        assert!(ok.success);
        assert_eq!(ok.stdout, "hello");
        let failed = resolver(&["-c", "printf partial; exit 3"], 5000).unwrap();
        assert!(!failed.success);
        assert_eq!(failed.stdout, "partial");
    }

    #[cfg(unix)]
    #[test]
    fn model_resolver_refuses_oversize_output_and_non_utf8() {
        let big = resolver(&["-c", "head -c 40000 /dev/zero"], 5000).unwrap_err();
        assert_eq!(big.kind(), io::ErrorKind::InvalidData);
        assert!(resolver(&["-c", "printf '\\377'"], 5000).is_err());
        // exactly the cap is still accepted
        let at_cap = resolver(&["-c", "head -c 16384 /dev/zero | tr '\\0' a"], 5000).unwrap();
        assert_eq!(at_cap.stdout.len(), 16 * 1024);
    }

    #[cfg(unix)]
    #[test]
    fn model_resolver_times_out_and_reports_a_missing_program() {
        let started = Instant::now();
        let err = resolver(&["-c", "sleep 30"], 200).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the child must be killed, not awaited"
        );
        let missing = RealHost::new(PathBuf::from("/"))
            .run_model_resolver("/nonexistent/resolver", &[], Duration::from_secs(1))
            .unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    }

    #[cfg(unix)]
    #[test]
    fn read_regular_file_refuses_symlinks_and_oversize_files() {
        let dir = std::env::temp_dir().join(format!("rnm-regular-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("real"), "12345").unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
        let host = RealHost::new(dir.clone());
        assert_eq!(host.read_regular_file("/real", 5).unwrap(), "12345");
        assert!(
            host.read_regular_file("/real", 4).is_err(),
            "one byte over the cap"
        );
        assert!(
            host.read_regular_file("/link", 100).is_err(),
            "a symlink is never followed"
        );
        assert!(
            host.read_regular_file("/", 100).is_err(),
            "a directory is not a regular file"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// O_PATH pins a name without opening its data. Reject symlinks before following them, and
// apply NO_XDEV below the mount anchor even if the mount table has changed since classification.
#[cfg(target_os = "linux")]
fn backup_open(parent: RawFd, path: &Path, flags: i32, resolve: u64) -> io::Result<File> {
    let path = if path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        path
    };
    let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())?;
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (libc::O_PATH | libc::O_CLOEXEC | flags) as u64;
    how.resolve = resolve | libc::RESOLVE_NO_SYMLINKS;
    // SAFETY: name and how are valid for the duration of the syscall. On success it returns
    // a new file descriptor, which File takes ownership of.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            parent,
            name.as_ptr(),
            &how,
            std::mem::size_of_val(&how),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd as RawFd) })
}

#[cfg(target_os = "linux")]
struct RealBackupTree(File);

#[cfg(target_os = "linux")]
impl RealBackupTree {
    fn open(&self, path: &str, flags: i32) -> io::Result<File> {
        backup_open(
            self.0.as_raw_fd(),
            Path::new(path),
            flags,
            libc::RESOLVE_BENEATH | libc::RESOLVE_NO_XDEV,
        )
    }
}

#[cfg(target_os = "linux")]
impl BackupTree for RealBackupTree {
    fn stat(&self, path: &str) -> io::Result<Option<PathStat>> {
        let file = match self.open(path, libc::O_NOFOLLOW) {
            Ok(file) => file,
            Err(e) if e.raw_os_error() == Some(libc::EXDEV) => return Ok(None),
            Err(e) => return Err(e),
        };
        let meta = file.metadata()?;
        if !meta.is_file() && !meta.is_dir() {
            return Ok(None);
        }
        let mtime = meta
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Ok(Some(PathStat {
            is_dir: meta.is_dir(),
            size: meta.len(),
            mtime,
        }))
    }

    fn entries(&self, path: &str) -> io::Result<BackupEntries<'_>> {
        let dir = self.open(path, libc::O_DIRECTORY)?;
        let entries =
            std::fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))?.map(|entry| {
                entry?.file_name().into_string().map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "directory entry name is not UTF-8",
                    )
                })
            });
        Ok(Box::new(entries))
    }

    fn available(&self) -> io::Result<u64> {
        // SAFETY: fstatvfs fills the plain-data struct on success. The directory fd is held
        // throughout the call.
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstatvfs(self.0.as_raw_fd(), &mut stat) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(stat.f_bavail as u64 * stat.f_frsize as u64)
    }
}

// Callers must inspect the final component with symlink_metadata.
#[cfg(not(target_os = "linux"))]
fn resolve_no_symlink_parents(anchor: &Path, relative: &Path) -> io::Result<PathBuf> {
    let mut cur = anchor.to_path_buf();
    let anchor_meta = std::fs::symlink_metadata(&cur)?;
    if anchor_meta.file_type().is_symlink() {
        return Err(io::Error::from_raw_os_error(libc::ELOOP));
    }
    for comp in relative.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::Normal(part) => {
                let cur_meta = std::fs::symlink_metadata(&cur)?;
                if cur_meta.file_type().is_symlink() {
                    return Err(io::Error::from_raw_os_error(libc::ELOOP));
                }
                if !cur_meta.is_dir() {
                    return Err(io::Error::from_raw_os_error(libc::ENOTDIR));
                }
                cur.push(part);
            }
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
    }
    Ok(cur)
}

#[cfg(not(target_os = "linux"))]
struct PortableBackupTree<'a> {
    host: &'a RealHost,
    root: PathBuf,
}

#[cfg(not(target_os = "linux"))]
impl BackupTree for PortableBackupTree<'_> {
    fn stat(&self, path: &str) -> io::Result<Option<PathStat>> {
        let target = resolve_no_symlink_parents(&self.root, Path::new(path))?;
        let meta = std::fs::symlink_metadata(&target)?;
        if !meta.is_file() && !meta.is_dir() {
            return Ok(None);
        }
        let mtime = meta
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Ok(Some(PathStat {
            is_dir: meta.is_dir(),
            size: meta.len(),
            mtime,
        }))
    }

    fn entries(&self, path: &str) -> io::Result<BackupEntries<'_>> {
        let dir = resolve_no_symlink_parents(&self.root, Path::new(path))?;
        let meta = std::fs::symlink_metadata(&dir)?;
        if meta.file_type().is_symlink() {
            return Err(io::Error::from_raw_os_error(libc::ELOOP));
        }
        if !meta.is_dir() {
            return Err(io::Error::from_raw_os_error(libc::ENOTDIR));
        }
        let entries = std::fs::read_dir(dir)?.map(|entry| {
            entry?.file_name().into_string().map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "directory entry name is not UTF-8",
                )
            })
        });
        Ok(Box::new(entries))
    }

    fn available(&self) -> io::Result<u64> {
        let path = self
            .root
            .to_str()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "non-UTF-8 path"))?;
        Ok(native_statvfs(path)?.avail)
    }
}

#[cfg(windows)]
fn windows_statvfs(path: &Path) -> io::Result<FsStat> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            directory_name: *const u16,
            free_bytes_available_to_caller: *mut u64,
            total_number_of_bytes: *mut u64,
            total_number_of_free_bytes: *mut u64,
        ) -> i32;
        fn GetVolumePathNameW(
            file_name: *const u16,
            volume_path_name: *mut u16,
            buffer_length: u32,
        ) -> i32;
        fn GetVolumeInformationW(
            root_path_name: *const u16,
            volume_name_buffer: *mut u16,
            volume_name_size: u32,
            volume_serial_number: *mut u32,
            maximum_component_length: *mut u32,
            file_system_flags: *mut u32,
            file_system_name_buffer: *mut u16,
            file_system_name_size: u32,
        ) -> i32;
    }

    let _ = std::fs::metadata(path)?;
    if path.as_os_str().encode_wide().any(|c| c == 0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "nul in path"));
    }
    let dir = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut avail = 0u64;
    let mut total = 0u64;
    // SAFETY: `wide` is NUL-terminated UTF-16 and the out-pointers are valid u64s.
    if unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, std::ptr::null_mut()) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut vol_root = vec![0u16; wide.len() + 16];
    let mut serial = 0u32;
    // SAFETY: buffers are sized as passed to GetVolumePathNameW and GetVolumeInformationW.
    if unsafe { GetVolumePathNameW(wide.as_ptr(), vol_root.as_mut_ptr(), vol_root.len() as u32) }
        != 0
    {
        unsafe {
            GetVolumeInformationW(
                vol_root.as_ptr(),
                std::ptr::null_mut(),
                0,
                &mut serial,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            );
        }
    }
    Ok(FsStat {
        fs_id: u64::from(serial),
        total,
        avail,
    })
}
