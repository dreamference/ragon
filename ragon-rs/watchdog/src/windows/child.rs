//! Other programs, each asked within a fixed time and with a bounded answer.

use super::api::{self, Job, Known};
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

/// Run a fixed command, without a shell and with nothing of the watchdog's environment: its exit code
/// and its output, or `None` without an answer in time. What it started ends with it.
pub fn run(command: &[String], limit: Duration) -> Option<(i32, String)> {
    let (program, arguments) = command.split_first()?;
    let folder = api::known(Known::System).ok()?;
    let job = Job::new().ok()?;
    // A name is one of the system's own programs; a full path stays what it is.
    let mut child = Command::new(folder.join(program))
        .args(arguments)
        .env_clear()
        .env("SystemRoot", folder.parent()?)
        .current_dir(&folder)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;
    let end = Instant::now() + limit;
    if job.take(&child).is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    let pipe = child.stdout.take()?;
    let (send, answer) = mpsc::channel();
    thread::spawn(move || {
        let mut output = Vec::new();
        let read = pipe
            .take(crate::child::OUTPUT_LIMIT as u64 + 1)
            .read_to_end(&mut output);
        let _ = send.send(read.ok().map(|_| output));
    });
    let status = loop {
        if let Some(status) = child.try_wait().ok()? {
            break status;
        }
        if Instant::now() >= end {
            return None;
        }
        thread::sleep(Duration::from_millis(10));
    };
    // Whatever it left behind holds the pipe open, and ends here.
    drop(job);
    let left = end.saturating_duration_since(Instant::now());
    let output = answer
        .recv_timeout(left.max(Duration::from_secs(1)))
        .ok()??;
    if output.len() > crate::child::OUTPUT_LIMIT {
        return None;
    }
    Some((status.code()?, String::from_utf8(output).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_child_has_a_deadline_and_a_bounded_answer() {
        let system = api::known(Known::System).unwrap();
        let shell = |script: &str, limit| {
            let cmd = system.join("cmd.exe").to_str().unwrap().to_owned();
            let line = [cmd, "/d".into(), "/c".into(), script.into()];
            run(&line, Duration::from_millis(limit))
        };
        let said = |text: &str, code| Some((code, text.to_owned()));
        assert_eq!(shell("echo yes& exit 3", 10_000), said("yes\r\n", 3));
        assert_eq!(
            shell("for /l %i in (1,1,9000) do @echo 123456789", 30_000),
            None
        );
        let start = Instant::now();
        // A program left behind holds the pipe, and one that never ends holds everything.
        assert_eq!(
            shell("start /b ping -n 30 127.0.0.1 >&2 & echo yes", 10_000),
            said("yes\r\n", 0)
        );
        assert_eq!(shell("ping -n 30 127.0.0.1", 500), None);
        assert!(start.elapsed() < Duration::from_secs(15));
    }
}
