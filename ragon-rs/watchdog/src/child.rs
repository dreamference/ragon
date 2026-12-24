//! Other programs and local ports, each asked within a fixed time and with a bounded answer. Windows
//! has its own way to run a program (`windows::child`).

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(unix)]
use std::process::{Child, Command, Stdio};
#[cfg(unix)]
use std::thread;
use std::time::{Duration, Instant};

/// More than any answer the watchdog reads.
pub const OUTPUT_LIMIT: usize = 64 * 1024;

/// Run a fixed command, without a shell and with nothing of the watchdog's environment: its exit code
/// and its output, or `None` without an answer in time. What it started ends with it at the deadline.
#[cfg(unix)]
pub fn run(command: &[String], limit: Duration) -> Option<(i32, String)> {
    let (program, arguments) = command.split_first()?;
    let mut child = Command::new(program)
        .args(arguments)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let answer = wait(&mut child, limit);
    if answer.is_none() {
        // The group as well: the child may itself be waiting for a program of its own.
        if let Some(group) = i32::try_from(child.id())
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        let _ = child.wait();
    }
    answer
}

#[cfg(unix)]
fn wait(child: &mut Child, limit: Duration) -> Option<(i32, String)> {
    let end = Instant::now() + limit;
    let mut pipe = child.stdout.take()?;
    // A program that the child left behind can hold the pipe open, so no read may wait.
    rustix::fs::fcntl_setfl(&pipe, rustix::fs::OFlags::NONBLOCK).ok()?;
    let mut output = Vec::new();
    let mut part = [0; 4096];
    loop {
        // Looked at before the pipe: what an ended child wrote is all there.
        let ended = child.try_wait().ok()?;
        loop {
            match pipe.read(&mut part) {
                Ok(0) => break,
                Ok(count) if output.len() + count <= OUTPUT_LIMIT => {
                    output.extend_from_slice(&part[..count]);
                }
                Ok(_) => return None,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(_) => return None,
            }
        }
        if let Some(status) = ended {
            return Some((status.code()?, String::from_utf8(output).ok()?));
        }
        if Instant::now() >= end {
            return None;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// What a port of this computer did with one plain read.
#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    /// Nothing takes connections there.
    Closed,
    /// The connection was taken, or waits to be, and nothing came within the time.
    Silent,
    /// The first bytes, up to the limit. None at all is an answer too: it closed the connection.
    Said(Vec<u8>),
}

/// `GET path` on `127.0.0.1:port`. There is no way to name another computer.
pub fn get(port: u16, path: &str, bytes: usize, limit: Duration) -> Answer {
    let end = Instant::now() + limit;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = match TcpStream::connect_timeout(&address, limit) {
        Ok(stream) => stream,
        // A full queue. Windows refuses then, and needs seconds to say that a port is closed.
        Err(error) if cfg!(unix) && error.kind() == ErrorKind::TimedOut => return Answer::Silent,
        Err(_) => return Answer::Closed,
    };
    let request =
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    let _ = stream.set_write_timeout(Some(limit));
    let _ = stream.write_all(request.as_bytes());
    let mut said = Vec::new();
    let mut part = [0; 4096];
    while said.len() < bytes {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() || stream.set_read_timeout(Some(left)).is_err() {
            break;
        }
        match stream.read(&mut part) {
            Ok(0) => return Answer::Said(said),
            Ok(count) => said.extend_from_slice(&part[..count]),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                break;
            }
            // It closed the connection hard, so it lives.
            Err(_) => return Answer::Said(said),
        }
    }
    if said.is_empty() {
        Answer::Silent
    } else {
        said.truncate(bytes);
        Answer::Said(said)
    }
}
