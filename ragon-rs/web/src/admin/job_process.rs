//! The process of a local Admin job, held while it is checked and ended, so that a cancel reaches
//! this process and never another one that got its number.
use std::time::Duration;

/// What the system says of a process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    /// It runs no more (an ended process still waiting for its parent included).
    Gone,
    /// It started then, in the platform's own unit.
    Since(u64),
    /// Something is there and its start cannot be read.
    Unknown,
}

const UNKNOWN: &str = "The job was not cancelled: Ragon cannot tell whether that process is still this job, so it did not stop it.";
const STILL_RUNNING: &str = "The job was not cancelled: its process is still running.";
const NO_RECORD: &str = "The job was not cancelled: the record of its process cannot be read, so Ragon does not know what to stop.";
const WAIT: Duration = Duration::from_secs(5);

/// The number and the start time in a job's `.pid` file; an older file has the number alone.
fn recorded(text: &str) -> Option<(u32, Option<u64>)> {
    let mut words = text.split_whitespace();
    let pid = words.next()?.parse().ok().filter(|pid| *pid > 1 && i32::try_from(*pid).is_ok())?;
    let started = words.next().map(str::parse).transpose().ok()?;
    words.next().is_none().then_some((pid, started))
}

/// What `spawn_detached_job` keeps of a job's process: the start time with the number names one process.
pub(super) fn record_of(pid: u32) -> String {
    match state_of(pid) {
        State::Since(started) => format!("{pid} {started}"),
        State::Gone | State::Unknown => pid.to_string(),
    }
}

/// What runs under a number right now.
pub(super) fn state_of(pid: u32) -> State {
    Held::open(pid).map_or_else(|state| state, |held| held.state())
}

/// Whether the recorded process is known to have exited.
pub(super) fn recorded_process_is_gone(record: &str) -> bool {
    let Some((pid, started)) = recorded(record) else { return false };
    match state_of(pid) {
        State::Gone => true,
        State::Since(now) => started.is_some_and(|then| then != now),
        State::Unknown => false,
    }
}

/// Ends the process a job's `.pid` file (`None`: it could not be read) names, through `end`.
/// `Ok` once that process runs no more; `Err` says why it may still run.
pub(super) fn stop(record: Option<&str>, end: impl FnOnce(&Held) -> Result<(), &'static str>) -> Result<(), &'static str> {
    let Some((pid, started)) = record.and_then(recorded) else { return Err(NO_RECORD) };
    // Check before acting. A backend may signal only while it can keep that identity stable.
    let held = match Held::open(pid) {
        Ok(held) => held,
        Err(State::Gone) => return Ok(()),
        Err(_) => return Err(UNKNOWN),
    };
    match (held.state(), started) {
        (State::Gone, _) => return Ok(()),
        (State::Unknown, _) | (State::Since(_), None) => return Err(UNKNOWN),
        // The number went to another process, which it can only do once the job's own has ended.
        (State::Since(now), Some(started)) if now != started => return Ok(()),
        (State::Since(_), Some(_)) => {}
    }
    end(&held)?;
    if held.ended_within(WAIT) { Ok(()) } else { Err(STILL_RUNNING) }
}

/// A process the system keeps apart from any later one with its number.
#[cfg(target_os = "linux")]
pub(super) struct Held {
    pid: u32,
    fd: std::os::fd::OwnedFd,
}

#[cfg(target_os = "linux")]
impl Held {
    /// The process under `pid` now, or why there is none to hold.
    fn open(pid: u32) -> Result<Held, State> {
        use std::os::fd::FromRawFd;
        // SAFETY: the call takes two numbers; a descriptor it returns is new and this value's own.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
        match i32::try_from(fd) {
            Ok(fd) if fd >= 0 => Ok(Held { pid, fd: unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) } }),
            _ if std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) => Err(State::Gone),
            _ => Err(State::Unknown),
        }
    }

    fn state(&self) -> State {
        if self.ended_within(Duration::ZERO) {
            return State::Gone;
        }
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{}/stat", self.pid)) else { return State::Unknown };
        // After the name in parentheses: the state, then the start time as the twentieth field.
        let mut fields = stat.rfind(')').and_then(|end| stat.get(end + 2..)).unwrap_or_default().split(' ');
        fields.nth(19).and_then(|field| field.parse().ok()).map_or(State::Unknown, State::Since)
    }

    /// Asks the process to end.
    pub(super) fn end(&self) -> Result<(), &'static str> {
        use std::os::fd::AsRawFd;
        // SAFETY: the descriptor is this value's own; no signal information is passed.
        unsafe {
            libc::syscall(libc::SYS_pidfd_send_signal, self.fd.as_raw_fd(), libc::SIGTERM, std::ptr::null::<libc::siginfo_t>(), 0);
        }
        Ok(())
    }

    fn ended_within(&self, wait: Duration) -> bool {
        use std::os::fd::AsRawFd;
        let until = std::time::Instant::now() + wait;
        loop {
            let left = until.saturating_duration_since(std::time::Instant::now());
            let mut poll = libc::pollfd { fd: self.fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: one entry, this function's own. The descriptor is readable once the process ended.
            let ready = unsafe { libc::poll(&mut poll, 1, left.as_millis() as libc::c_int) };
            if ready > 0 {
                return poll.revents & libc::POLLIN != 0;
            }
            // A signal to this process cuts the wait short; anything else is the end of it.
            if ready == 0 || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                return false;
            }
        }
    }
}

/// An observation by number and start time. It can establish exit, but cannot address a signal.
#[cfg(all(unix, not(target_os = "linux")))]
pub(super) struct Held {
    pid: u32,
    started: u64,
}

#[cfg(all(unix, not(target_os = "linux")))]
impl Held {
    /// The process under `pid` now, or why there is none to hold.
    fn open(pid: u32) -> Result<Held, State> {
        match Self::look(pid) {
            State::Since(started) => Ok(Held { pid, started }),
            state => Err(state),
        }
    }

    fn look(pid: u32) -> State {
        use ragon_supervisor::footprint::{Footprint, SystemFootprint};
        let Ok(pid) = i32::try_from(pid) else { return State::Gone };
        match SystemFootprint.started(pid) {
            Some(started) => State::Since(started),
            None if Self::waits_for_its_parent(pid) => State::Gone,
            // SAFETY: signal 0 only asks whether the process is there.
            None if unsafe { libc::kill(pid, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) => State::Gone,
            None => State::Unknown,
        }
    }

    /// Whether the process has ended and only its exit code is left; signal 0 still finds it.
    #[cfg(target_os = "macos")]
    fn waits_for_its_parent(pid: i32) -> bool {
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        // SAFETY: a plain structure of numbers, for which zero is valid, and its own size. The
        // argument 1 includes ended processes.
        unsafe {
            let mut info: libc::proc_bsdinfo = std::mem::zeroed();
            libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 1, (&raw mut info).cast(), size) == size && info.pbi_status == libc::SZOMB
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn waits_for_its_parent(_pid: i32) -> bool {
        false
    }

    fn state(&self) -> State {
        match Self::look(self.pid) {
            State::Since(now) if now != self.started => State::Gone,
            state => state,
        }
    }

    pub(super) fn end(&self) -> Result<(), &'static str> {
        Err("The job was not cancelled: this system cannot safely stop a job by its process number.")
    }

    fn ended_within(&self, _wait: Duration) -> bool {
        self.state() == State::Gone
    }
}

/// A process with an open handle: Windows gives its number to no other one while the handle is open.
#[cfg(windows)]
pub(super) struct Held {
    pid: u32,
    handle: std::os::windows::io::OwnedHandle,
}

#[cfg(windows)]
impl Held {
    /// The process under `pid` now, or why there is none to hold.
    fn open(pid: u32) -> Result<Held, State> {
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, GetLastError};
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE};
        // SAFETY: a handle it returns is new and this value's own.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid);
            if handle != 0 {
                return Ok(Held { pid, handle: std::os::windows::io::OwnedHandle::from_raw_handle(handle as _) });
            }
            Err(if GetLastError() == ERROR_INVALID_PARAMETER { State::Gone } else { State::Unknown })
        }
    }

    fn state(&self) -> State {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::GetProcessTimes;
        if self.ended_within(Duration::ZERO) {
            return State::Gone;
        }
        let empty = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut created, mut ended, mut kernel, mut user) = (empty, empty, empty, empty);
        // SAFETY: the handle is this value's own; every pointer is to a local.
        if unsafe { GetProcessTimes(self.handle.as_raw_handle() as _, &mut created, &mut ended, &mut kernel, &mut user) } == 0 {
            return State::Unknown;
        }
        State::Since(u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
    }

    /// Ends the process and, where taskkill may, those it started. In a session over the network
    /// without administrator rights taskkill refuses every process, also one this account may end.
    pub(super) fn end(&self) -> Result<(), &'static str> {
        self.taskkill(&["/T", "/F"]);
        self.terminate();
        Ok(())
    }

    /// Ends the process itself, without taskkill. The open handle keeps the number its own, so the
    /// second handle, with the right to end it, is of the same process.
    fn terminate(&self) -> bool {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
        // SAFETY: a handle the first call returns is new and closed with `handle`.
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, self.pid);
            if handle == 0 {
                return false;
            }
            let handle = OwnedHandle::from_raw_handle(handle as _);
            TerminateProcess(handle.as_raw_handle() as _, 1) != 0
        }
    }

    fn taskkill(&self, how: &[&str]) -> bool {
        use std::process::Stdio;
        std::process::Command::new(ragon_safegit::programs::system("taskkill.exe"))
            .args(["/PID", &self.pid.to_string()])
            .args(how)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    fn ended_within(&self, wait: Duration) -> bool {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        // SAFETY: the handle is this value's own.
        unsafe { WaitForSingleObject(self.handle.as_raw_handle() as _, wait.as_millis() as u32) == WAIT_OBJECT_0 }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};

    /// A process of a test, ended with it.
    pub(in crate::admin) struct Running(pub(in crate::admin) Child);

    impl Running {
        /// One that ends when it is asked to, or (`stubborn`, not on Windows) one that does not.
        pub(in crate::admin) fn start(stubborn: bool) -> Running {
            let mut command = if cfg!(windows) {
                let mut ping = Command::new("ping");
                ping.args(["-n", "60", "127.0.0.1"]);
                ping
            } else {
                let mut shell = Command::new("sh");
                shell.args(["-c", if stubborn { "trap '' TERM; echo; exec sleep 60" } else { "echo; exec sleep 60" }]);
                shell
            };
            let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).spawn().unwrap();
            // It says when it is ready, so a signal cannot arrive before its trap is set.
            std::io::Read::read_exact(child.stdout.as_mut().unwrap(), &mut [0u8; 1]).unwrap();
            Running(child)
        }

        pub(in crate::admin) fn alive(&mut self) -> bool {
            std::thread::sleep(Duration::from_millis(300));
            self.0.try_wait().unwrap().is_none()
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// An end that the system refuses (Windows: a program without a window ends only by force), or
    /// that the process does not follow.
    pub(in crate::admin) fn end_in_vain(held: &Held) -> Result<(), &'static str> {
        #[cfg(windows)]
        {
            assert!(!held.taskkill(&["/T"]), "the system was to refuse this");
            Ok(())
        }
        #[cfg(not(windows))]
        held.end()
    }

    #[test]
    fn a_record_is_a_number_and_a_start_or_the_number_alone() {
        assert_eq!(recorded("12 345\n"), Some((12, Some(345))));
        assert_eq!(recorded("12"), Some((12, None)));
        for text in ["", " ", "x", "12 x", "12 3 4", "0 3", "1 3", "-1 3", "4294967295 3"] {
            assert_eq!(recorded(text), None, "{text:?}");
        }
    }

    /// The number of a held process that has ended may name another one by the time it is ended.
    #[cfg(unix)]
    #[test]
    fn an_end_reaches_the_held_process_and_not_the_next_one_with_its_number() {
        let (first, mut next) = (Running::start(false), Running::start(false));
        let mut held = Held::open(first.0.id()).ok().unwrap();
        drop(first);
        held.pid = next.0.id();
        let _ = held.end();
        assert!(next.alive(), "a process that only has the number was ended");
        assert!(held.ended_within(Duration::ZERO));
    }

    /// Where taskkill refuses (a session over the network without administrator rights), this
    /// alone ends the job.
    #[cfg(windows)]
    #[test]
    fn a_held_process_ends_without_taskkill() {
        let mut process = Running::start(false);
        let held = Held::open(process.0.id()).ok().unwrap();
        assert!(held.terminate(), "{}", std::io::Error::last_os_error());
        assert!(held.ended_within(WAIT));
        assert!(!process.alive());
    }

    /// Windows keeps the number for the held process, also once it has ended.
    #[cfg(windows)]
    #[test]
    fn the_number_of_a_held_process_names_no_other_one() {
        let first = Running::start(false);
        let pid = first.0.id();
        let held = Held::open(pid).ok().unwrap();
        assert!(matches!(held.state(), State::Since(_)));
        drop(first);
        assert!(held.ended_within(WAIT));
        assert_eq!((held.state(), state_of(pid)), (State::Gone, State::Gone));
    }
}
