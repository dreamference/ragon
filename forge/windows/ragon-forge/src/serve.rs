//! `ragon-forge serve`: the one process the supervisor's sidecar framework starts for the forge
//! (ragon-rs/supervisor/sidecars/forge.json; process contract I2 of the Windows interfaces).
//!
//! Before Forgejo starts it makes the folders private, decides the role (a second forge of record
//! is refused) and renders `app.ini` with the ports the framework passes. It then runs
//! `forgejo web` as its child (logs on the same stdout and stderr), makes the accounts once the
//! health check answers, passes a stop on to Forgejo and exits with Forgejo's exit code. What the
//! child starts dies with it: the framework runs every sidecar in its own Job Object.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::anonymity;
use crate::app_ini::{self, Ports};
use crate::backup;
use crate::forgejo::{Forgejo, ensure_accounts, read_secret};
use crate::role::{self, Advertised};
use crate::settings::{self, Paths};

/// What `serve` needs from its command line.
#[derive(Clone, Debug)]
pub struct Serve {
    pub host: String,
    pub node_id: String,
    pub run_user: String,
    pub ports: Ports,
    /// The forges other nodes advertise (`_ragon-forge._tcp`), for the role rule; None when no
    /// browse result was handed over (a node with no kept role then refuses, src/role.rs).
    pub found: Option<Vec<Advertised>>,
    /// How long the accounts wait for the health check after Forgejo starts.
    pub ready_within: Duration,
}

/// The exit code when the forge refuses to start (the role rule, its folders, its `app.ini`);
/// stderr's last line says why.
pub const REFUSED: i32 = 3;

/// Steps before Forgejo starts. Returns the role, or why the forge must not start.
pub fn prepare(forgejo: &Forgejo, s: &Serve) -> Result<String, String> {
    let paths = &forgejo.paths;
    // Before `make_folders`, which would put an empty data folder where a broken-off restore left none.
    backup::settle_swap(forgejo, &s.host, &s.run_user)?;
    settings::make_folders(paths).map_err(|e| format!("the forge's folders: {e}"))?;
    let role = role::decide(&paths.state(), &s.node_id, s.found.as_deref()).map_err(|e| e.to_string())?;
    role::may_start(&role, &paths.state())?;
    app_ini::write_with(paths, &s.host, &role, &s.run_user, s.ports).map_err(|e| format!("app.ini: {e}"))?;
    Ok(role)
}

/// `forgejo web` against the node's config, with the forge's environment and PATH.
pub fn web_command(forgejo: &Forgejo) -> Command {
    let mut cmd = forgejo.command(&["web"]);
    cmd.stdin(Stdio::null()).stdout(Stdio::inherit()).stderr(Stdio::inherit());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Its own process group, so a Ctrl-Break can be sent to Forgejo alone (patch 0004 shuts it
        // down on Ctrl-Break).
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    cmd
}

/// One `GET` on the forge's loopback port: the status code and the body.
pub fn get(port: u16, path: &str, token: Option<&str>, timeout: Duration) -> Option<(u16, String)> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, timeout).ok()?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let auth = token.map(|t| format!("Authorization: token {t}\r\n")).unwrap_or_default();
    let request = format!("GET {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n{auth}Connection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).ok()?;
    let mut answer = Vec::new();
    let _ = stream.take(64 * 1024 * 1024).read_to_end(&mut answer);
    let answer = String::from_utf8_lossy(&answer).into_owned();
    let (head, body) = answer.split_once("\r\n\r\n")?;
    let status = head.lines().next()?.split_whitespace().nth(1)?.parse().ok()?;
    Some((status, body.to_string()))
}

/// True when `GET /api/healthz` on the forge's HTTP port answers 200 with `"status": "pass"`.
pub fn healthy(port: u16, timeout: Duration) -> bool {
    get(port, "/api/healthz", None, timeout)
        .is_some_and(|(status, body)| health_passes(&format!("HTTP/1.1 {status} -\r\n\r\n{body}")))
}

/// Repositories per page of the listing (forge_repositories.py PAGE_SIZE).
const PAGE_SIZE: usize = 50;

/// Every repository on the forge, private ones included (forge-admin's token), or None; the same
/// request as forge_repositories.py `all`.
pub fn repositories(port: u16, token: &str) -> Option<Vec<serde_json::Value>> {
    let mut found = Vec::new();
    for page in 1..=1000 {
        let path = format!("/api/v1/repos/search?limit={PAGE_SIZE}&page={page}&private=true");
        let (status, body) = get(port, &path, Some(token), Duration::from_secs(10))?;
        if status != 200 {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(&body).ok()?;
        let data = value.get("data")?.as_array()?.clone();
        let last = data.len() < PAGE_SIZE;
        found.extend(data);
        if last {
            break;
        }
    }
    Some(found)
}

/// The anonymity hook into every repository (as `ragon-admin forge` does at start and on its tick).
pub fn install_hooks(paths: &Paths, port: u16) -> Result<usize, String> {
    let token = read_secret(paths, "admin-token")?.ok_or("no forge-admin token yet")?;
    let repos = repositories(port, &token).ok_or("the forge did not list its repositories")?;
    anonymity::install_all(paths, &repos).map_err(|e| e.to_string())
}

/// How often the hooks are written again, so new repositories get theirs (Linux: the tick).
pub const HOOK_INTERVAL: Duration = Duration::from_secs(600);

/// The health answer's rule: status 200 and a JSON body whose `status` is `pass`.
pub fn health_passes(answer: &str) -> bool {
    let mut parts = answer.splitn(2, "\r\n\r\n");
    let head = parts.next().unwrap_or_default();
    let body = parts.next().unwrap_or_default();
    let ok = head.lines().next().is_some_and(|l| l.split_whitespace().nth(1) == Some("200"));
    ok && serde_json::from_str::<serde_json::Value>(body.trim())
        .ok()
        .is_some_and(|v| v.get("status").and_then(|s| s.as_str()) == Some("pass"))
}

/// Waits for the health check, then makes the accounts (idempotent: done once per data folder).
fn accounts_when_ready(forgejo: &Forgejo, port: u16, within: Duration) {
    let start = Instant::now();
    while !healthy(port, Duration::from_secs(2)) {
        if start.elapsed() >= within {
            eprintln!("forge: no healthy answer within {} s; the accounts wait for the next start", within.as_secs());
            return;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    match ensure_accounts(forgejo) {
        Ok(Some(_)) => eprintln!("forge: accounts made; the owner's password is in the forge's secrets folder"),
        Ok(None) => {}
        Err(why) => eprintln!("forge: accounts: {why}"),
    }
    loop {
        if let Err(why) = install_hooks(&forgejo.paths, port) {
            eprintln!("forge: anonymity hooks: {why}");
        }
        std::thread::sleep(HOOK_INTERVAL);
    }
}

/// Forgejo's pid while it runs, for the stop handler.
static CHILD: AtomicU32 = AtomicU32::new(0);

/// Runs the forge until Forgejo exits; returns the exit code the wrapper ends with.
pub fn serve(paths: &Paths, install: &Path, s: &Serve) -> i32 {
    let forgejo = Forgejo::new(paths, install);
    let role = match prepare(&forgejo, s) {
        Ok(role) => role,
        Err(why) => {
            eprintln!("{why}");
            return REFUSED;
        }
    };
    eprintln!("forge prepared: {role}, http {} ssh {}", s.ports.http, s.ports.ssh);
    let mut child: Child = match web_command(&forgejo).spawn() {
        Ok(child) => child,
        Err(e) => {
            eprintln!("cannot start {}: {e}", forgejo.program.display());
            return REFUSED;
        }
    };
    CHILD.store(child.id(), Ordering::SeqCst);
    stop::install();
    let (f, port, within) = (forgejo.clone(), s.ports.http, s.ready_within);
    std::thread::spawn(move || accounts_when_ready(&f, port, within));
    let status = child.wait();
    CHILD.store(0, Ordering::SeqCst);
    let _ = crate::sqlite::checkpoint(&paths.database());
    exit_code(status)
}

/// Forgejo's exit code, passed through; a signal's end counts as a failure.
fn exit_code(status: std::io::Result<ExitStatus>) -> i32 {
    match status {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("waiting for forgejo: {e}");
            1
        }
    }
}

/// Passing a stop on to Forgejo, so it closes the database and its listeners itself.
#[cfg(unix)]
mod stop {
    use super::{CHILD, Ordering};

    extern "C" fn forward(signal: libc::c_int) {
        let pid = CHILD.load(Ordering::SeqCst);
        if pid != 0 {
            // SAFETY: kill is async-signal-safe; the pid is Forgejo's, stored before the handler.
            unsafe { libc::kill(pid as libc::pid_t, signal) };
        }
    }

    pub fn install() {
        for signal in [libc::SIGTERM, libc::SIGINT] {
            // SAFETY: installs a handler that only calls kill(2).
            unsafe { libc::signal(signal, forward as *const () as libc::sighandler_t) };
        }
    }
}

#[cfg(windows)]
mod stop {
    use super::{CHILD, Ordering};
    use windows_sys::Win32::Foundation::{BOOL, FALSE, TRUE};
    use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent, SetConsoleCtrlHandler};

    unsafe extern "system" fn forward(_event: u32) -> BOOL {
        let pid = CHILD.load(Ordering::SeqCst);
        if pid == 0 {
            return FALSE;
        }
        // Forgejo leads its own process group (CREATE_NEW_PROCESS_GROUP): the group id is its pid.
        // SAFETY: plain Win32 call with a process group id.
        unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) };
        TRUE
    }

    pub fn install() {
        // SAFETY: registers a handler that only reads an atomic and sends a console event.
        unsafe { SetConsoleCtrlHandler(Some(forward), TRUE) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_needs_200_and_a_passing_status() {
        let pass =
            "HTTP/1.1 200 OK\r\nContent-Type: application/health+json\r\n\r\n{\"status\":\"pass\",\"checks\":{}}";
        assert!(health_passes(pass));
        assert!(!health_passes("HTTP/1.1 200 OK\r\n\r\n{\"status\":\"fail\"}"));
        assert!(!health_passes("HTTP/1.1 503 Service Unavailable\r\n\r\n{\"status\":\"pass\"}"));
        assert!(!health_passes("HTTP/1.1 200 OK\r\n\r\nnot json"));
        assert!(!health_passes(""));
    }

    #[test]
    fn nothing_listening_is_not_healthy() {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert!(!healthy(free, Duration::from_millis(200)));
    }

    #[test]
    fn a_served_health_answer_is_read() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = conn.read(&mut buf);
            conn.write_all(b"HTTP/1.1 200 OK\r\n\r\n{\"status\": \"pass\"}").unwrap();
        });
        assert!(healthy(port, Duration::from_secs(2)));
        server.join().unwrap();
    }

    #[test]
    fn the_web_command_runs_forgejo_web_against_the_node_config() {
        let f = Forgejo::new(&Paths::at("/f"), Path::new("/i/forge"));
        let cmd = web_command(&f);
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(args, ["web", "--config", "/f/data/custom/conf/app.ini", "--work-path", "/f/data"]);
    }

    #[test]
    fn prepare_renders_the_ports_it_is_given() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path());
        let s = Serve {
            host: "winnode".into(),
            node_id: "winnode".into(),
            run_user: "ragon".into(),
            ports: Ports { http: 3300, ssh: 2322 },
            found: Some(Vec::new()),
            ready_within: Duration::from_secs(1),
        };
        prepare(&Forgejo::new(&paths, dir.path()), &s).unwrap();
        let ini = app_ini::parse(&std::fs::read_to_string(paths.app_ini()).unwrap());
        assert_eq!(ini["server.HTTP_PORT"], "3300");
        assert_eq!(ini["server.SSH_PORT"], "2322");
        assert_eq!(ini["server.SSH_LISTEN_PORT"], "2322");
    }

    #[cfg(unix)]
    #[test]
    fn forgejos_exit_code_is_passed_through() {
        let status = Command::new("sh").args(["-c", "exit 7"]).status();
        assert_eq!(exit_code(status), 7);
    }
}
