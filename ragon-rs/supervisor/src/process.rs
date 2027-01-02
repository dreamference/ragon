//! The engine as a child process: started from a program and its arguments, stdout and stderr
//! appended to `engine.log` in the state directory (while `[features] telemetry` is on, the size of
//! each line instead: specs/DREAMFERENCE_OBSERVABILITY.md O4). It dies with the supervisor: on Windows it runs
//! in the supervisor's Job Object (src/windows_job.rs); on macOS it leads a process group of its own
//! that a guard process kills when the supervisor exits (src/macos_guard.rs).

use std::fs::OpenOptions;
use std::io;
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

use crate::core::Engine;

pub struct ChildEngine {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub log_path: Option<PathBuf>,
    /// Variables set for the process on top of the supervisor's own (a sidecar's descriptor).
    pub env: Vec<(String, String)>,
    /// Pipe stdout and stderr to the caller ([`ChildEngine::take_output`]) instead of `log_path`:
    /// a sidecar's log is written by the supervisor, rotated (src/sidecar_log.rs).
    pub capture: bool,
    pub mac_pictures: Option<(PathBuf, Option<u32>)>,
    /// End every process the program left behind when it exits or is killed (a sidecar: a launcher
    /// whose children would keep its port and memory). Windows: its Job Object is terminated; Unix:
    /// it leads a process group, and the group is killed.
    pub reap_tree: bool,
    output: Option<(ChildStdout, ChildStderr)>,
    /// Writes the sizes of the program's lines to `log_path` while telemetry is on. One for all
    /// starts: what the last one still prints and the next one's lines share a file that rotates.
    sizes: Option<crate::sidecar_log::Shared>,
    child: Option<Child>,
    #[cfg(windows)]
    job: crate::windows_job::Job,
    /// Windows: the running program shares the supervisor's console (a supervisor run from a
    /// terminal), instead of having one of its own (the service, which has none).
    #[cfg(windows)]
    shares_console: bool,
    #[cfg(target_os = "macos")]
    guard: Option<i32>,
}

impl ChildEngine {
    pub fn new(program: PathBuf, args: Vec<String>, log_path: Option<PathBuf>) -> io::Result<Self> {
        Ok(Self {
            program,
            args,
            log_path,
            env: Vec::new(),
            capture: false,
            mac_pictures: None,
            reap_tree: false,
            output: None,
            sizes: None,
            child: None,
            #[cfg(windows)]
            job: crate::windows_job::Job::new()?,
            #[cfg(windows)]
            shares_console: false,
            #[cfg(target_os = "macos")]
            guard: None,
        })
    }

    /// The arguments of the next start.
    pub fn set_args(&mut self, args: Vec<String>) {
        self.args = args;
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    /// A handle to the engine's Job Object for the memory watchdog (src/host_watch.rs). The job
    /// outlives each engine process, so one handle serves every restart.
    #[cfg(windows)]
    pub fn watchdog_target(&self) -> io::Result<crate::windows_job::Job> {
        self.job.duplicate()
    }

    /// The last start's stdout and stderr, when [`ChildEngine::capture`] is set.
    pub fn take_output(&mut self) -> Option<(ChildStdout, ChildStderr)> {
        self.output.take()
    }

    /// The log of sizes in the place of `log_path`, when telemetry is on as the program starts.
    fn sizes(&mut self) -> Option<crate::sidecar_log::Shared> {
        let path = self.log_path.as_ref().filter(|_| !self.capture && crate::telemetry::on())?;
        let (dir, stem) = (path.parent()?, path.file_stem()?.to_string_lossy());
        let new = || Arc::new(Mutex::new(crate::sidecar_log::Log::new(dir, &stem).without_content(true)));
        Some(self.sizes.get_or_insert_with(new).clone())
    }

    fn output(&self, piped: bool) -> io::Result<(Stdio, Stdio)> {
        if piped {
            return Ok((Stdio::piped(), Stdio::piped()));
        }
        match &self.log_path {
            Some(path) => {
                let file = OpenOptions::new().create(true).append(true).open(path)?;
                Ok((Stdio::from(file.try_clone()?), Stdio::from(file)))
            }
            None => Ok((Stdio::null(), Stdio::null())),
        }
    }
}

impl Engine for ChildEngine {
    fn start(&mut self) -> io::Result<u32> {
        let sizes = self.sizes();
        let (out, err) = self.output(self.capture || sizes.is_some())?;
        let mut command = Command::new(&self.program);
        command.args(&self.args).envs(self.env.iter().map(|(k, v)| (k, v))).stdin(Stdio::null()).stdout(out).stderr(err);
        if let Some((home, memory_gb)) = &self.mac_pictures
            && let Some(message) = crate::mac_pictures::apply(&mut command, &self.program, &self.args, home, *memory_gb)
        {
            eprintln!("server run: {message}");
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // A sidecar (`reap_tree`) gets a process group of its own, so a stop's Ctrl-Break goes
            // to it alone (never to group 0, which holds the sender), and a supervisor with a
            // console gives it that console (a Ctrl-Break needs a shared one); without one, it gets
            // its own, hidden. The engine keeps its flags: its own hidden console, no group.
            use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
            self.shares_console = self.reap_tree && has_console();
            let flags = if !self.reap_tree {
                crate::windows_job::ENGINE_CREATION_FLAGS
            } else if self.shares_console {
                (crate::windows_job::ENGINE_CREATION_FLAGS & !CREATE_NO_WINDOW) | CREATE_NEW_PROCESS_GROUP
            } else {
                crate::windows_job::ENGINE_CREATION_FLAGS | CREATE_NEW_PROCESS_GROUP
            };
            command.creation_flags(flags);
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        if self.reap_tree {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut child = command.spawn()?;
        #[cfg(windows)]
        if let Err(e) = self.job.adopt_suspended(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        let pid = child.id();
        let piped = child.stdout.take().zip(child.stderr.take());
        #[cfg(target_os = "macos")]
        match crate::macos_guard::spawn(pid) {
            Ok(guard) => self.guard = Some(guard),
            Err(e) => {
                let _ = crate::macos_guard::kill_group(pid);
                let _ = child.wait();
                return Err(io::Error::new(e.kind(), format!("cannot fork the engine's guard: {e}")));
            }
        }
        match (sizes, piped) {
            (Some(log), Some((out, err))) => {
                crate::sidecar_log::pump(out, log.clone());
                crate::sidecar_log::pump(err, log);
            }
            (_, piped) => self.output = piped,
        }
        self.child = Some(child);
        Ok(pid)
    }

    fn try_wait(&mut self) -> io::Result<Option<i32>> {
        let Some(child) = self.child.as_mut() else { return Ok(Some(-1)) };
        match child.try_wait()? {
            Some(status) => {
                let pid = child.id();
                self.child = None;
                if self.reap_tree {
                    self.end_leftovers(pid);
                }
                self.reap_guard();
                Ok(Some(status.code().unwrap_or(-1)))
            }
            None => Ok(None),
        }
    }

    fn kill(&mut self) -> io::Result<()> {
        let Some(mut child) = self.child.take() else { return Ok(()) };
        #[cfg(windows)]
        let killed = self.job.terminate(1).or_else(|_| child.kill());
        #[cfg(target_os = "macos")]
        let killed = crate::macos_guard::kill_group(child.id()).or_else(|_| child.kill());
        #[cfg(not(any(windows, target_os = "macos")))]
        let killed = if self.reap_tree { kill_group(child.id()).or_else(|_| child.kill()) } else { child.kill() };
        let waited = child.wait().map(|_| ());
        self.reap_guard();
        killed.or(waited)
    }
}

impl ChildEngine {
    /// Asks the running program to end in order: `SIGTERM` (to its process group when
    /// [`ChildEngine::reap_tree`] is set) on Unix; on Windows a Ctrl-Break to its process group, on
    /// the console it shares with the supervisor or on its own ([`ctrl_break`]), which reaches it and
    /// its console children, as a console program's Ctrl-Break handler expects. Returns whether the
    /// request went out; without one the kill follows at once.
    pub fn ask_to_end(&mut self) -> bool {
        let Some(child) = self.child.as_ref() else { return false };
        let pid = child.id();
        #[cfg(unix)]
        {
            unsafe extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            const SIGTERM: i32 = 15;
            #[cfg(target_os = "macos")]
            let group = true;
            #[cfg(not(target_os = "macos"))]
            let group = self.reap_tree;
            let target = if group { -(pid as i32) } else { pid as i32 };
            // SAFETY: a plain system call.
            unsafe { kill(target, SIGTERM) == 0 }
        }
        #[cfg(windows)]
        {
            // Only a sidecar has a process group of its own to send it to.
            self.reap_tree && ctrl_break(pid, self.shares_console)
        }
    }

    /// After the program itself exited: ends whatever it left running ([`ChildEngine::reap_tree`]).
    /// Errors are ignored (nothing left is the usual case).
    fn end_leftovers(&mut self, pid: u32) {
        #[cfg(windows)]
        {
            let _ = pid;
            let _ = self.job.terminate(1);
        }
        #[cfg(target_os = "macos")]
        {
            let _ = crate::macos_guard::kill_group(pid);
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let _ = kill_group(pid);
        }
    }

    /// macOS: waits for the exited engine's guard (it exits with the engine), so none is left behind.
    fn reap_guard(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(guard) = self.guard.take() {
            crate::macos_guard::reap(guard, std::time::Duration::from_secs(2));
        }
    }
}

impl Drop for ChildEngine {
    fn drop(&mut self) {
        let _ = self.kill();
    }
}

/// Whether the supervisor has a console (run from a terminal or over SSH; the service has none).
#[cfg(windows)]
pub fn has_console() -> bool {
    let mut ids = [0u32; 1];
    // SAFETY: the buffer holds one id, as the length says; the call fails (0) without a console.
    unsafe { windows_sys::Win32::System::Console::GetConsoleProcessList(ids.as_mut_ptr(), 1) != 0 }
}

/// Sends Ctrl-Break to the process group `pid` leads (it was started with
/// `CREATE_NEW_PROCESS_GROUP`): it and the console programs it started get it, the supervisor never
/// does. On a console the supervisor shares with it (`shared`) the event is sent at once; otherwise
/// the supervisor, which then has no console, attaches to the program's own for the send and frees
/// it again. Windows resets the console control handlers when a process attaches to or frees a
/// console, so a handler that swallows every event is installed after each attach (and removed
/// after the free): should an event reach the supervisor anyway, it does not end it.
#[cfg(windows)]
fn ctrl_break(pid: u32, shared: bool) -> bool {
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::{BOOL, FALSE, TRUE};
    use windows_sys::Win32::System::Console::{
        AttachConsole, CTRL_BREAK_EVENT, FreeConsole, GenerateConsoleCtrlEvent, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE,
        STD_OUTPUT_HANDLE, SetConsoleCtrlHandler, SetStdHandle,
    };
    unsafe extern "system" fn swallow(_event: u32) -> BOOL {
        TRUE
    }
    if shared {
        // SAFETY: a plain Win32 call to a group on this process's own console.
        return unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) != 0 };
    }
    // One console at a time for the whole process.
    static ATTACH: Mutex<()> = Mutex::new(());
    let _one = ATTACH.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: plain Win32 calls; the handler only returns TRUE.
    unsafe {
        // AttachConsole points this process's standard handles at the child's console, and
        // FreeConsole leaves them there. A service has no console of its own, so its stderr then
        // names a console it left and every write fails with "Access is denied"; `eprintln!` panics
        // on that (the W16 soak's silent supervisor). Put the handles back as they were.
        let std_handles = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(|which| (which, GetStdHandle(which)));
        if AttachConsole(pid) == 0 {
            return false;
        }
        let swallowing = SetConsoleCtrlHandler(Some(swallow), TRUE) != 0;
        let sent = swallowing && GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) != 0;
        FreeConsole();
        if swallowing {
            SetConsoleCtrlHandler(Some(swallow), FALSE);
        }
        for (which, handle) in std_handles {
            SetStdHandle(which, handle);
        }
        sent
    }
}

/// `SIGKILL` to a process group (its leader's pid).
#[cfg(all(unix, not(target_os = "macos")))]
fn kill_group(leader: u32) -> io::Result<()> {
    unsafe extern "C" {
        fn killpg(pgrp: i32, sig: i32) -> i32;
    }
    const SIGKILL: i32 = 9;
    // SAFETY: a plain system call.
    if unsafe { killpg(leader as i32, SIGKILL) } == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Whether process `pid` runs. One that this account may not open belongs to another account or a service: it runs.
#[cfg(windows)]
pub fn is_running(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    // SAFETY: the handle is checked before use and closed once; the wait returns at once.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle == 0 {
            return still_runs(Err(GetLastError()));
        }
        let waited = WaitForSingleObject(handle, 0);
        CloseHandle(handle);
        still_runs(Ok(waited))
    }
}

/// What Windows' answer about a process says: that of a wait of no length for its end, or the error with which it was
/// not opened. Its exit code says less: a process can end with the code that stands for one that has not ended.
#[cfg(any(windows, test))]
fn still_runs(answer: Result<u32, u32>) -> bool {
    /// `WAIT_OBJECT_0`: it has ended.
    const ENDED: u32 = 0;
    /// `ERROR_ACCESS_DENIED`: it is there, and belongs to another account or a service.
    const ACCESS_DENIED: u32 = 5;
    match answer {
        Ok(waited) => waited != ENDED,
        Err(error) => error == ACCESS_DENIED,
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Gone, or a zombie waiting for its new parent.
    fn gone(pid: u32) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat.rsplit_once(')').is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')),
            Err(_) => true,
        }
    }

    fn left_behind(reap_tree: bool) -> u32 {
        let dir = std::env::temp_dir().join(format!("reap-tree-{}-{reap_tree}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("pid");
        let _ = std::fs::remove_file(&file);
        let script = format!("sleep 300 & echo $! > {}; exit 1", file.display());
        let mut child = ChildEngine::new("/bin/sh".into(), vec!["-c".into(), script], None).unwrap();
        child.reap_tree = reap_tree;
        child.start().unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < until, "the launcher did not exit");
            std::thread::sleep(Duration::from_millis(20));
        }
        let pid: u32 = std::fs::read_to_string(&file).unwrap().trim().parse().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        pid
    }

    #[test]
    fn a_launchers_leftover_child_ends_with_it_when_the_tree_is_reaped() {
        let pid = left_behind(true);
        let until = Instant::now() + Duration::from_secs(3);
        while !gone(pid) {
            assert!(Instant::now() < until, "leftover {pid} still runs");
            std::thread::sleep(Duration::from_millis(20));
        }
        // Without it (the engine's way) the child is left alone; end it here.
        let pid = left_behind(false);
        assert!(!gone(pid));
        let _ = std::process::Command::new("kill").args(["-KILL", &pid.to_string()]).status();
    }

    fn sh(script: &str) -> ChildEngine {
        ChildEngine::new("/bin/sh".into(), vec!["-c".into(), script.into()], None).unwrap()
    }

    fn wait_exit(child: &mut ChildEngine) -> i32 {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(code) = child.try_wait().unwrap() {
                return code;
            }
            assert!(Instant::now() < until, "the program did not exit");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Starts a shell that backgrounds a `sleep 300`, writes its pid to a file and waits; returns
    /// the engine and the sleeper's pid.
    fn with_sleeper(tag: &str, reap_tree: bool) -> (ChildEngine, u32) {
        let dir = std::env::temp_dir().join(format!("proc-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("pid");
        let _ = std::fs::remove_file(&file);
        let mut child = sh(&format!("sleep 300 & echo $! > {}; wait", file.display()));
        child.reap_tree = reap_tree;
        child.start().unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        let pid = loop {
            if let Some(pid) = std::fs::read_to_string(&file).ok().and_then(|t| t.trim().parse::<u32>().ok()) {
                break pid;
            }
            assert!(Instant::now() < until, "no pid written");
            std::thread::sleep(Duration::from_millis(20));
        };
        let _ = std::fs::remove_dir_all(&dir);
        (child, pid)
    }

    fn wait_gone(pid: u32) {
        let until = Instant::now() + Duration::from_secs(5);
        while !gone(pid) {
            assert!(Instant::now() < until, "{pid} still runs");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn end(pid: u32) {
        let _ = std::process::Command::new("kill").args(["-KILL", &pid.to_string()]).status();
    }

    #[test]
    fn the_descriptors_env_reaches_the_program_on_top_of_the_supervisors() {
        let mut child = sh("test \"$SIDECAR_GAP_A\" = one && test \"$SIDECAR_GAP_B\" = two");
        child.env = vec![("SIDECAR_GAP_A".into(), "one".into()), ("SIDECAR_GAP_B".into(), "two".into())];
        child.start().unwrap();
        assert_eq!(wait_exit(&mut child), 0);
        let mut bare = sh("test \"$SIDECAR_GAP_A\" = one");
        bare.start().unwrap();
        assert_eq!(wait_exit(&mut bare), 1);
    }

    #[test]
    fn capture_pipes_both_streams_to_the_caller_and_hands_them_over_once() {
        use std::io::Read;
        let mut child = sh("echo to-out; echo to-err >&2");
        child.capture = true;
        child.start().unwrap();
        let (mut out, mut err) = child.take_output().expect("piped output");
        assert!(child.take_output().is_none(), "the pipes are handed over once");
        let (mut o, mut e) = (String::new(), String::new());
        out.read_to_string(&mut o).unwrap();
        err.read_to_string(&mut e).unwrap();
        assert_eq!((o.trim(), e.trim()), ("to-out", "to-err"));
        assert_eq!(wait_exit(&mut child), 0);
        let mut plain = sh("exit 0");
        plain.start().unwrap();
        assert!(plain.take_output().is_none());
        wait_exit(&mut plain);
    }

    #[test]
    fn ask_to_end_without_a_running_program_sends_nothing() {
        let mut child = sh("exit 0");
        assert!(!child.ask_to_end());
    }

    #[test]
    fn ask_to_end_sends_sigterm_to_the_whole_group_of_a_reaped_tree() {
        let (mut child, sleeper) = with_sleeper("term-tree", true);
        assert!(child.ask_to_end());
        wait_exit(&mut child);
        wait_gone(sleeper);
    }

    #[test]
    fn ask_to_end_signals_only_the_program_when_the_tree_is_not_reaped() {
        let (mut child, sleeper) = with_sleeper("term-one", false);
        assert!(child.ask_to_end());
        wait_exit(&mut child);
        assert!(!gone(sleeper), "the sleeper was not signalled");
        end(sleeper);
    }

    #[test]
    fn kill_ends_the_group_of_a_reaped_tree_and_only_the_program_otherwise() {
        let (mut child, sleeper) = with_sleeper("kill-tree", true);
        child.kill().unwrap();
        wait_gone(sleeper);
        assert_eq!(child.try_wait().unwrap(), Some(-1));

        let (mut child, sleeper) = with_sleeper("kill-one", false);
        child.kill().unwrap();
        assert!(!gone(sleeper), "a plain engine kill leaves the grandchild");
        end(sleeper);
        child.kill().unwrap();
    }
}

#[cfg(test)]
mod liveness_tests {
    use super::*;

    /// #3696: an ordinary account may not open a service's or another account's process.
    #[test]
    fn a_process_that_may_not_be_opened_is_alive() {
        const ACCESS_DENIED: u32 = 5;
        const NO_SUCH_PROCESS: u32 = 87;
        assert!(still_runs(Err(ACCESS_DENIED)));
        assert!(!still_runs(Err(NO_SUCH_PROCESS)));
        const WAIT_TIMEOUT: u32 = 258;
        const WAIT_FAILED: u32 = u32::MAX;
        assert!(still_runs(Ok(WAIT_TIMEOUT)));
        // Not known to have ended.
        assert!(still_runs(Ok(WAIT_FAILED)));
        // An ended process can be opened for as long as somebody holds it.
        assert!(!still_runs(Ok(0)));
    }

    /// Any number can be an exit code, also the one that Windows gives for a process that has not ended. As long as
    /// somebody holds the ended process, as its parent does here, it can still be opened.
    #[cfg(windows)]
    #[test]
    fn an_ended_process_that_its_parent_still_holds_is_not_running() {
        let start = |words: &[&str]| Command::new("cmd.exe").arg("/c").args(words).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        let mut waits = start(&["set", "/p", "line="]);
        assert!(is_running(waits.id()));
        for code in ["0", "1", "259"] {
            let mut ended = start(&["exit", code]);
            assert_eq!(ended.wait().unwrap().code().unwrap().to_string(), code);
            assert!(!is_running(ended.id()), "exit code {code}");
        }
        waits.kill().unwrap();
        waits.wait().unwrap();
        assert!(!is_running(waits.id()));
    }
}
