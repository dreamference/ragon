//! `ragon node remote watch --listen 127.0.0.1:<port>`: the `netbird` sidecar (see [`crate::peer`]).
//!
//! A loopback HTTP listener with two routes: `GET /healthz` answers 200 while the watcher runs (the
//! supervisor's health check: a stopped NetBird client is reported in the detail, not by
//! restarting the watcher), and `GET /status` answers [`crate::peer::status_body`] at once.
//!
//! The client is asked by a thread of its own, once every [`CACHE`], and `/status` serves its
//! latest answer: the supervisor asks with a one-second deadline (interfaces I2), and the client's
//! CLI may take up to [`CLIENT_TIMEOUT`]. Its output is read while it runs, so an answer larger
//! than the pipe's buffer cannot stall it.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use crate::peer::{Observed, parse_status};

/// How long one answer of the client is reused.
pub const CACHE: Duration = Duration::from_secs(5);
/// How long the client's CLI may take.
pub const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_LIMIT: usize = 8 * 1024;
/// The most a client may take to send its request.
const REQUEST_WAIT: Duration = Duration::from_secs(2);
/// The most of the client's output that is kept (its status of a large overlay is well under it).
const OUTPUT_LIMIT: u64 = 4 * 1024 * 1024;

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
    // Drained by a thread while the child runs; the answer arrives when the output ends.
    let (sent, received) = mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let mut limited = stdout.take(OUTPUT_LIMIT);
            let _ = limited.read_to_end(&mut out);
            // The rest is read and dropped, so the child never blocks on a full pipe.
            let _ = std::io::copy(&mut limited.into_inner(), &mut std::io::sink());
            let _ = sent.send(out);
        });
    }
    let out = match received.recv_timeout(CLIENT_TIMEOUT) {
        Ok(out) => out,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Observed::NoClient(format!("no answer in {} s", CLIENT_TIMEOUT.as_secs()));
        }
    };
    let _ = child.wait();
    match parse_status(&String::from_utf8_lossy(&out)) {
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
    // One deadline for the whole request: a client that sends a byte now and then must not hold the
    // one accept loop (the supervisor's health check waits one second).
    let deadline = std::time::Instant::now() + REQUEST_WAIT;
    let mut buffer = vec![0u8; REQUEST_LIMIT];
    let mut read = 0;
    while read < buffer.len() {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        let _ = stream.set_read_timeout(Some(left));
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

/// The watcher: binds `listen` (loopback only) and serves until the process is stopped. `observe`
/// runs on its own thread, once every [`CACHE`]; until its first answer `/status` says so.
pub fn serve(listen: SocketAddr, mut observe: impl FnMut() -> Observed + Send + 'static) -> Result<(), String> {
    if !listen.ip().is_loopback() {
        return Err(format!("the watcher listens on loopback only, not {listen}"));
    }
    let listener = TcpListener::bind(listen).map_err(|error| ragon_supervisor::firewall::listener_error(listen.port(), error))?;
    let latest = Arc::new(Mutex::new(crate::peer::status_body(&Observed::NoClient("not asked yet".to_string()))));
    let writer = latest.clone();
    std::thread::spawn(move || {
        loop {
            let body = crate::peer::status_body(&observe());
            *writer.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = body;
            std::thread::sleep(CACHE);
        }
    });
    let mut status = || latest.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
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

    /// A watcher on a free loopback port. The port is found by binding and releasing it, so a test
    /// running beside this one may take it first; then `serve` returns at once (its bind fails)
    /// and this tries another port rather than talking to the other test's watcher.
    fn start(observe: impl FnMut() -> Observed + Send + Clone + 'static) -> SocketAddr {
        for _ in 0..20 {
            let addr = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
            let observe = observe.clone();
            let serving = std::thread::spawn(move || serve(addr, observe));
            for _ in 0..100 {
                if serving.is_finished() {
                    break;
                }
                if TcpStream::connect(addr).is_ok() {
                    std::thread::sleep(Duration::from_millis(20));
                    if !serving.is_finished() {
                        return addr;
                    }
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        panic!("watcher did not start");
    }

    #[test]
    fn health_and_status_answer_and_the_client_is_asked_once_per_cache_period() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        let ip = crate::peer::test_overlay_ip();
        let observed_ip = ip.clone();
        let addr = start(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Observed::Status(PeerState {
                fqdn: "ragon-abc.netbird.selfhosted".into(),
                ip: observed_ip.clone(),
                management: true,
                signal: true,
                peers_connected: 1,
                peers_total: 2,
            })
        });
        assert!(get(addr, "GET /healthz HTTP/1.1\r\nHost: x\r\n\r\n").starts_with("HTTP/1.1 200 OK"));
        let first = wait_for(addr, "1 of 2 peers connected");
        assert!(first.starts_with("HTTP/1.1 200 OK"), "{first}");
        assert!(first.contains(&format!("ragon-abc.netbird.selfhosted ({ip}), 1 of 2 peers connected")), "{first}");
        let _ = get(addr, "GET /status HTTP/1.1\r\n\r\n");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(get(addr, "GET /other HTTP/1.1\r\n\r\n").starts_with("HTTP/1.1 404"));
        assert!(get(addr, "POST /status HTTP/1.1\r\n\r\n").starts_with("HTTP/1.1 405"));
    }

    fn wait_for(addr: SocketAddr, text: &str) -> String {
        for _ in 0..200 {
            let answer = get(addr, "GET /status HTTP/1.1\r\n\r\n");
            if answer.contains(text) {
                return answer;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("/status never said {text:?}");
    }

    #[test]
    fn status_answers_within_the_supervisors_second_while_the_client_is_slow() {
        let addr = start(|| {
            std::thread::sleep(Duration::from_secs(3));
            Observed::NoClient("slow".into())
        });
        let asked = std::time::Instant::now();
        let answer = get(addr, "GET /status HTTP/1.1\r\n\r\n");
        assert!(asked.elapsed() < Duration::from_secs(1), "{:?}", asked.elapsed());
        assert!(answer.contains("not asked yet"), "{answer}");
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

    /// `ask_client` on a script this test just wrote. Another test's child forked while the script
    /// was open for writing keeps that descriptor until its exec, and Linux refuses to run a file
    /// open for writing (ETXTBSY, os error 26): ask again until that child has moved on.
    #[cfg(unix)]
    fn ask_written_script(fake: &Path) -> Observed {
        for _ in 0..100 {
            match ask_client(fake) {
                Observed::NoClient(reason) if reason.contains("os error 26") => std::thread::sleep(Duration::from_millis(20)),
                observed => return observed,
            }
        }
        ask_client(fake)
    }

    #[cfg(unix)]
    #[test]
    fn the_clients_answer_is_read_from_its_cli() {
        let dir = std::env::temp_dir().join(format!("ragon-remote-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("netbird");
        let ip = crate::peer::test_overlay_ip();
        std::fs::write(&fake, "#!/bin/sh\necho '{\"netbirdIp\":\"OVERLAY_IP/16\",\"fqdn\":\"ragon-n.netbird.selfhosted\",\"management\":{\"connected\":true},\"signal\":{\"connected\":true},\"peers\":{\"total\":0,\"connected\":0}}'\n".replace("OVERLAY_IP", &ip)).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let observed = ask_written_script(&fake);
        assert!(matches!(&observed, Observed::Status(state) if state.up() && state.ip == ip), "{observed:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn an_answer_larger_than_the_pipe_is_read_in_full() {
        let dir = std::env::temp_dir().join(format!("ragon-remote-watch-big-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("netbird");
        // 512 KiB of padding before the fields: a pipe holds 64 KiB, so a reader that waits for
        // the exit first never sees the end.
        let ip = crate::peer::test_overlay_ip();
        std::fs::write(&fake, "#!/bin/sh\nprintf '{\"pad\":\"'\nhead -c 524288 /dev/zero | tr '\\0' a\nprintf '\",\"netbirdIp\":\"OVERLAY_IP/16\",\"fqdn\":\"ragon-n.netbird.selfhosted\",\"management\":{\"connected\":true},\"signal\":{\"connected\":true},\"peers\":{\"total\":0,\"connected\":0}}'\n".replace("OVERLAY_IP", &ip)).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let asked = std::time::Instant::now();
        let observed = ask_written_script(&fake);
        assert!(matches!(&observed, Observed::Status(state) if state.up()), "{observed:?}");
        assert!(asked.elapsed() < CLIENT_TIMEOUT, "{:?}", asked.elapsed());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_client_is_found_where_join_installs_it() {
        let path = client_path(true, Some(Path::new(r"D:\PF")), None);
        assert!(path.to_string_lossy().ends_with("netbird.exe"));
        assert!(path.starts_with(r"D:\PF"));
        assert_eq!(client_path(false, None, Some(PathBuf::from("/opt/nb"))), if Path::new("/usr/local/bin/netbird").is_file() { PathBuf::from("/usr/local/bin/netbird") } else { PathBuf::from("/opt/nb") });
    }

    #[test]
    fn a_client_that_drips_its_request_does_not_hold_the_listener() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = std::thread::spawn(move || {
            let mut stream = TcpStream::connect(addr).unwrap();
            for _ in 0..16 {
                if stream.write_all(b"G").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        });
        let (mut stream, _) = listener.accept().unwrap();
        let started = std::time::Instant::now();
        answer(&mut stream, &mut || "{}".to_string());
        assert!(started.elapsed() < Duration::from_secs(4), "held for {:?}", started.elapsed());
        drop(stream);
        let _ = client.join();
    }
}
