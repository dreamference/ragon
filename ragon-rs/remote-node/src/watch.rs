//! `ragon node remote watch --listen 127.0.0.1:<port>`: the `netbird` sidecar (see [`crate::peer`]).
//!
//! A loopback HTTP listener with two routes: `GET /healthz` answers 200 while the watcher runs (the
//! supervisor's health check: a stopped NetBird client is reported in the detail, not by
//! restarting the watcher), and `GET /status` answers [`crate::peer::status_body`], asking the
//! client at most once every [`CACHE`].

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::peer::{Observed, parse_status};

/// How long one answer of the client is reused.
pub const CACHE: Duration = Duration::from_secs(5);
/// How long the client's CLI may take.
pub const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_LIMIT: usize = 8 * 1024;

/// NetBird's client CLI: where `ragon remote join` installs it (ragon-rs/src/remote_join.rs
/// `windows_client_path`, `/usr/local/bin/netbird`), else on PATH.
pub fn client_path(windows: bool, program_files: Option<&Path>, on_path: Option<PathBuf>) -> PathBuf {
    let fixed = if windows {
        program_files.map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(r"C:\Program Files")).join("Ragon").join("NetBird").join("netbird.exe")
    } else {
        PathBuf::from("/usr/local/bin/netbird")
    };
    if fixed.is_file() { fixed } else { on_path.unwrap_or(fixed) }
}

/// Runs `<client> status --json` with a time limit.
pub fn ask_client(client: &Path) -> Observed {
    let mut child = match Command::new(client)
        .args(["status", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => return Observed::NoClient(format!("{} cannot be run ({error})", client.display())),
    };
    let deadline = Instant::now() + CLIENT_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Observed::NoClient(format!("no answer in {} s", CLIENT_TIMEOUT.as_secs()));
            }
        }
    }
    let mut out = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.read_to_string(&mut out);
    }
    match parse_status(&out) {
        Ok(state) => Observed::Status(state),
        Err(_) => Observed::NoClient("its service does not answer".to_string()),
    }
}

/// One request: the route, from the request line. Anything but `GET` is refused.
fn route(request: &str) -> Option<&str> {
    let line = request.lines().next()?;
    let mut words = line.split(' ');
    match (words.next(), words.next()) {
        (Some("GET"), Some(path)) => Some(path),
        _ => None,
    }
}

fn reply(stream: &mut TcpStream, status: &str, body: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// Answers one connection.
pub fn answer(stream: &mut TcpStream, status: &mut impl FnMut() -> String) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut buffer = vec![0u8; REQUEST_LIMIT];
    let mut read = 0;
    while read < buffer.len() {
        match stream.read(&mut buffer[read..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                read += n;
                if buffer[..read].windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
        }
    }
    let request = String::from_utf8_lossy(&buffer[..read]);
    match route(&request) {
        Some("/healthz") => reply(stream, "200 OK", "{\"ok\": true}"),
        Some("/status") => reply(stream, "200 OK", &status()),
        Some(_) => reply(stream, "404 Not Found", "{}"),
        None => reply(stream, "405 Method Not Allowed", "{}"),
    }
}

/// The watcher: binds `listen` (loopback only) and serves until the process is stopped.
pub fn serve(listen: SocketAddr, mut observe: impl FnMut() -> Observed) -> Result<(), String> {
    if !listen.ip().is_loopback() {
        return Err(format!("the watcher listens on loopback only, not {listen}"));
    }
    let listener = TcpListener::bind(listen).map_err(|error| format!("cannot listen on {listen}: {error}"))?;
    let mut cached: Option<(Instant, String)> = None;
    let mut status = || {
        if let Some((at, body)) = &cached {
            if at.elapsed() < CACHE {
                return body.clone();
            }
        }
        let body = crate::peer::status_body(&observe());
        cached = Some((Instant::now(), body.clone()));
        body
    };
    for stream in listener.incoming() {
        if let Ok(mut stream) = stream {
            answer(&mut stream, &mut status);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peer::PeerState;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn get(addr: SocketAddr, request: &str) -> String {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut out = String::new();
        stream.read_to_string(&mut out).unwrap();
        out
    }

    fn start(observe: impl FnMut() -> Observed + Send + 'static) -> SocketAddr {
        let addr = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        std::thread::spawn(move || serve(addr, observe));
        for _ in 0..100 {
            if TcpStream::connect(addr).is_ok() {
                return addr;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("watcher did not start");
    }

    #[test]
    fn health_and_status_answer_and_the_client_is_asked_once_per_cache_period() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        let addr = start(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Observed::Status(PeerState {
                fqdn: "ragon-abc.netbird.selfhosted".into(),
                ip: "100.92.0.9".into(),
                management: true,
                signal: true,
                peers_connected: 1,
                peers_total: 2,
            })
        });
        assert!(get(addr, "GET /healthz HTTP/1.1\r\nHost: x\r\n\r\n").starts_with("HTTP/1.1 200 OK"));
        let first = get(addr, "GET /status HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(first.starts_with("HTTP/1.1 200 OK"), "{first}");
        assert!(first.contains("ragon-abc.netbird.selfhosted (100.92.0.9), 1 of 2 peers connected"), "{first}");
        let _ = get(addr, "GET /status HTTP/1.1\r\n\r\n");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(get(addr, "GET /other HTTP/1.1\r\n\r\n").starts_with("HTTP/1.1 404"));
        assert!(get(addr, "POST /status HTTP/1.1\r\n\r\n").starts_with("HTTP/1.1 405"));
    }

    #[test]
    fn the_watcher_refuses_a_non_loopback_address() {
        assert!(serve("0.0.0.0:0".parse().unwrap(), || Observed::NoClient(String::new())).is_err());
    }

    #[test]
    fn a_missing_client_program_is_observed_not_fatal() {
        let observed = ask_client(Path::new("/nonexistent/netbird"));
        assert!(matches!(observed, Observed::NoClient(reason) if reason.contains("cannot be run")));
    }

    #[cfg(unix)]
    #[test]
    fn the_clients_answer_is_read_from_its_cli() {
        let dir = std::env::temp_dir().join(format!("ragon-remote-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("netbird");
        std::fs::write(&fake, "#!/bin/sh\necho '{\"netbirdIp\":\"100.92.0.9/16\",\"fqdn\":\"ragon-n.netbird.selfhosted\",\"management\":{\"connected\":true},\"signal\":{\"connected\":true},\"peers\":{\"total\":0,\"connected\":0}}'\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let observed = ask_client(&fake);
        assert!(matches!(&observed, Observed::Status(state) if state.up() && state.ip == "100.92.0.9"), "{observed:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_client_is_found_where_join_installs_it() {
        let path = client_path(true, Some(Path::new(r"D:\PF")), None);
        assert!(path.to_string_lossy().ends_with("netbird.exe"));
        assert!(path.starts_with(r"D:\PF"));
        assert_eq!(client_path(false, None, Some(PathBuf::from("/opt/nb"))), if Path::new("/usr/local/bin/netbird").is_file() { PathBuf::from("/usr/local/bin/netbird") } else { PathBuf::from("/opt/nb") });
    }
}
