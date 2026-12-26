//! A command and everything it started, ended together.
//!
//! A program that ends may leave others running, in a session of their own too. [`Contained`] ends
//! them and says so only when none is left:
//!
//! - Linux: a small supervisor stands between this process and the command. It adopts whatever
//!   loses its parent (`PR_SET_CHILD_SUBREAPER`), so when it has no child any more, nothing is left.
//! - Windows: the command starts inside a Job Object, before its first instruction.
//! - macOS: the process group, and for a disposable folder every process standing in it. One that
//!   left both is not seen: a caller must not rest on it.
//!
//! What a service of the system starts when asked (systemd, a container engine) is no child of the
//! command and is not ended.

use std::io;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

/// How long the rest of an ended command may take to end.
const ENDS: Duration = Duration::from_secs(10);

const LEFT: &str = "a process it started could not be ended";

pub struct Contained {
    child: Child,
    #[cfg(target_os = "linux")]
    quiet: std::io::PipeReader,
    #[cfg(windows)]
    job: job::Job,
}

impl Contained {
    pub fn child(&mut self) -> &mut Child {
        &mut self.child
    }

    /// Polls until `f` says so; `false` when [`ENDS`] is over first.
    fn within(mut f: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + ENDS;
        while !f() {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }
}

#[cfg(target_os = "linux")]
impl Contained {
    pub fn spawn(cmd: &mut Command) -> io::Result<Self> {
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        // Both ends close at an exec, so the command never holds one.
        let (quiet, says) = io::pipe()?;
        let fd = says.as_raw_fd();
        cmd.process_group(0);
        // SAFETY: `supervise` only makes system calls, which is what a forked child may do.
        unsafe {
            cmd.pre_exec(move || supervisor::supervise(fd));
        }
        let child = cmd.spawn()?;
        Ok(Self { child, quiet })
    }

    /// Ends the command and all it started. The supervisor does it, then ends itself.
    pub fn end(&mut self, disposable: Option<&Path>) -> Result<(), String> {
        // SAFETY: the supervisor is this process's own child and not waited for yet.
        unsafe {
            libc::kill(self.child.id() as i32, libc::SIGTERM);
        }
        let child = &mut self.child;
        if !Self::within(|| !matches!(child.try_wait(), Ok(None))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        self.settle(disposable)
    }

    /// After the command's end: nothing it started runs any more, or an error.
    pub fn settle(&mut self, _disposable: Option<&Path>) -> Result<(), String> {
        use std::io::Read;
        let mut said = [0u8; 1];
        match self.quiet.read(&mut said) {
            Ok(1) => Ok(()),
            _ => Err(LEFT.into()),
        }
    }
}

#[cfg(target_os = "linux")]
mod supervisor {
    use std::ffi::c_int;
    use std::io;
    use std::ptr::{null, null_mut};

    /// Runs in the forked child, before its exec. Returns in the process that becomes the command;
    /// the other one stays, ends what the command leaves, writes a byte to `quiet` when it has no
    /// child any more, and ends as the command did.
    ///
    /// # Safety
    /// Only for `pre_exec`: one thread, no allocation, system calls alone.
    pub unsafe fn supervise(quiet: c_int) -> io::Result<()> {
        unsafe {
            let mut wake: libc::sigset_t = std::mem::zeroed();
            let mut before: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut wake);
            libc::sigaddset(&mut wake, libc::SIGTERM);
            libc::sigaddset(&mut wake, libc::SIGCHLD);
            let own = libc::signal(libc::SIGCHLD, libc::SIG_DFL);
            if libc::sigprocmask(libc::SIG_BLOCK, &wake, &mut before) != 0
                || libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0
            {
                return Err(io::Error::last_os_error());
            }
            let command = libc::fork();
            if command < 0 {
                return Err(io::Error::last_os_error());
            }
            if command == 0 {
                libc::signal(libc::SIGCHLD, own);
                libc::sigprocmask(libc::SIG_SETMASK, &before, null_mut());
                return Ok(());
            }
            // Nothing stays open but `quiet`: the caller waits for the ends of its pipes.
            libc::dup2(quiet, 0);
            if libc::syscall(libc::SYS_close_range, 1, u32::MAX, 0) != 0 {
                for fd in 1..65536 {
                    libc::close(fd);
                }
            }
            let mut ended = None;
            loop {
                reap(command, &mut ended);
                if ended.is_some() || libc::sigwaitinfo(&wake, null_mut()) == libc::SIGTERM {
                    break;
                }
            }
            if end_children(command, &mut ended) {
                libc::write(0, [1u8].as_ptr().cast(), 1);
            }
            leave(ended)
        }
    }

    /// Waits for the children that have ended; `false` when there is none left at all.
    unsafe fn reap(command: c_int, ended: &mut Option<c_int>) -> bool {
        unsafe {
            loop {
                let mut status = 0;
                let pid = libc::waitpid(-1, &mut status, libc::WNOHANG);
                if pid == command {
                    *ended = Some(status);
                } else if pid == 0 {
                    return true;
                } else if pid < 0 && *libc::__errno_location() != libc::EINTR {
                    return false;
                }
            }
        }
    }

    unsafe fn end_children(command: c_int, ended: &mut Option<c_int>) -> bool {
        let pause = libc::timespec {
            tv_sec: 0,
            tv_nsec: 2_000_000,
        };
        for _ in 0..super::ENDS.as_millis() / 2 {
            unsafe {
                if !reap(command, ended) {
                    return true;
                }
                if !kill_children() {
                    return false;
                }
                libc::nanosleep(&pause, null_mut());
            }
        }
        false
    }

    /// Kills the children there are now. What they had started becomes a child and is met next time.
    unsafe fn kill_children() -> bool {
        unsafe {
            let list = c"/proc/thread-self/children".as_ptr();
            let fd = libc::open(list, libc::O_RDONLY | libc::O_CLOEXEC);
            if fd < 0 {
                return false;
            }
            let mut text = [0u8; 4096];
            let mut pid: c_int = 0;
            loop {
                let n = libc::read(fd, text.as_mut_ptr().cast(), text.len());
                if n <= 0 {
                    break;
                }
                for byte in text.iter().take(n as usize) {
                    if byte.is_ascii_digit() {
                        pid = pid * 10 + c_int::from(byte - b'0');
                    } else if pid > 1 {
                        libc::kill(pid, libc::SIGKILL);
                        pid = 0;
                    }
                }
            }
            libc::close(fd);
            true
        }
    }

    /// Ends as the command ended.
    unsafe fn leave(ended: Option<c_int>) -> ! {
        unsafe {
            let status = ended.unwrap_or(libc::SIGKILL);
            if libc::WIFSIGNALED(status) {
                let signal = libc::WTERMSIG(status);
                // No core of this process.
                libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
                libc::signal(signal, libc::SIG_DFL);
                let mut all: libc::sigset_t = std::mem::zeroed();
                libc::sigfillset(&mut all);
                libc::sigprocmask(libc::SIG_UNBLOCK, &all, null_mut());
                libc::kill(libc::getpid(), signal);
                libc::nanosleep(
                    &libc::timespec {
                        tv_sec: 1,
                        tv_nsec: 0,
                    },
                    null::<libc::timespec>().cast_mut(),
                );
            }
            libc::_exit(libc::WEXITSTATUS(status))
        }
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
impl Contained {
    pub fn spawn(cmd: &mut Command) -> io::Result<Self> {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
        Ok(Self {
            child: cmd.spawn()?,
        })
    }

    pub fn end(&mut self, disposable: Option<&Path>) -> Result<(), String> {
        let ended = self.settle(disposable);
        let _ = self.child.kill();
        let _ = self.child.wait();
        ended
    }

    /// After the command's end: nothing is left of its process group, nor, in a `disposable`
    /// folder, of the processes that stand there; or an error.
    pub fn settle(&mut self, disposable: Option<&Path>) -> Result<(), String> {
        let group = -(self.child.id() as i32);
        let child = &mut self.child;
        let gone = Self::within(|| {
            // SAFETY: the group is the one this command was started in.
            let sent = unsafe { libc::kill(group, libc::SIGKILL) };
            let none = sent != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
            // The first process of the group stays in it until it is waited for, and the answer to
            // a signal is then another one than for an empty group.
            !matches!(child.try_wait(), Ok(None)) && none
        });
        let left = |dir: &Path| {
            let there = standing_in(dir);
            for pid in &there {
                // SAFETY: a signal to one process.
                unsafe {
                    libc::kill(*pid, libc::SIGKILL);
                }
            }
            there.is_empty()
        };
        // The system names a folder by its real path.
        let dir = disposable.map(|dir| dir.canonicalize().unwrap_or(dir.to_path_buf()));
        if gone && dir.is_none_or(|dir| Self::within(|| left(&dir))) {
            Ok(())
        } else {
            Err(LEFT.into())
        }
    }
}

/// The processes whose current folder is `dir` or lies in it.
#[cfg(target_os = "macos")]
fn standing_in(dir: &Path) -> Vec<i32> {
    use std::os::unix::ffi::OsStrExt;
    let mut pids = vec![0i32; 16 * 1024];
    let bytes = (pids.len() * size_of::<i32>()) as i32;
    // SAFETY: the buffer is as long as said.
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    pids.truncate(n.max(0) as usize);
    pids.retain(|pid| {
        // SAFETY: a plain structure the system fills; its size is passed.
        let mut at: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
        let size = size_of::<libc::proc_vnodepathinfo>() as i32;
        let kind = libc::PROC_PIDVNODEPATHINFO;
        // SAFETY: as above.
        let got = unsafe { libc::proc_pidinfo(*pid, kind, 0, (&raw mut at).cast(), size) };
        if got != size || *pid == std::process::id() as i32 {
            return false;
        }
        let path: Vec<u8> = at
            .pvi_cdir
            .vip_path
            .as_flattened()
            .iter()
            .map(|c| *c as u8)
            .collect();
        let end = path.iter().position(|b| *b == 0).unwrap_or(path.len());
        Path::new(std::ffi::OsStr::from_bytes(&path[..end])).starts_with(dir)
    });
    pids
}

#[cfg(all(unix, not(target_os = "linux"), not(target_os = "macos")))]
fn standing_in(_dir: &Path) -> Vec<i32> {
    vec![]
}

#[cfg(windows)]
impl Contained {
    pub fn spawn(cmd: &mut Command) -> io::Result<Self> {
        use std::os::windows::process::CommandExt;
        // It runs nothing before it is in its job.
        const CREATE_SUSPENDED: u32 = 0x4;
        let mut child = cmd.creation_flags(CREATE_SUSPENDED).spawn()?;
        match job::Job::around(&child) {
            Ok(job) => Ok(Self { child, job }),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(e)
            }
        }
    }

    pub fn end(&mut self, disposable: Option<&Path>) -> Result<(), String> {
        let ended = self.settle(disposable);
        let _ = self.child.kill();
        let _ = self.child.wait();
        ended
    }

    /// After the command's end: its job holds no process any more, or an error.
    pub fn settle(&mut self, _disposable: Option<&Path>) -> Result<(), String> {
        self.job.end();
        if Self::within(|| self.job.is_empty()) {
            Ok(())
        } else {
            Err(LEFT.into())
        }
    }
}

/// Windows has no process groups to kill: a Job Object holds a command and all it starts.
#[cfg(windows)]
mod job {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> *mut c_void;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn TerminateJobObject(job: *mut c_void, exit_code: u32) -> i32;
        fn QueryInformationJobObject(
            job: *mut c_void,
            class: i32,
            info: *mut c_void,
            size: u32,
            returned: *mut u32,
        ) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtResumeProcess(process: *mut c_void) -> i32;
    }

    /// `JOBOBJECT_BASIC_ACCOUNTING_INFORMATION`.
    #[repr(C)]
    #[derive(Default)]
    struct Accounting {
        times: [i64; 4],
        page_faults: u32,
        total: u32,
        active: u32,
        terminated: u32,
    }

    pub struct Job(*mut c_void);

    impl Job {
        /// A job around a child that was started suspended, which then runs.
        pub fn around(child: &Child) -> io::Result<Self> {
            let process = child.as_raw_handle();
            // SAFETY: an unnamed job with default attributes; the child's handle lives as long as `child`.
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let job = Self(handle);
                if AssignProcessToJobObject(handle, process) == 0 {
                    return Err(io::Error::last_os_error());
                }
                if NtResumeProcess(process) < 0 {
                    return Err(io::Error::other("it could not be started in its job"));
                }
                Ok(job)
            }
        }

        /// Ends every process in the job.
        pub fn end(&self) {
            // SAFETY: the handle is this job's own and still open.
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }

        pub fn is_empty(&self) -> bool {
            const BASIC_ACCOUNTING: i32 = 1;
            let mut info = Accounting::default();
            let size = size_of::<Accounting>() as u32;
            // SAFETY: `info` has the layout and size of the class asked for.
            let got = unsafe {
                let info = (&raw mut info).cast();
                QueryInformationJobObject(
                    self.0,
                    BASIC_ACCOUNTING,
                    info,
                    size,
                    std::ptr::null_mut(),
                )
            };
            got != 0 && info.active == 0
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: the handle is this job's own, closed once.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Runs `cmd` to its end or to `deadline`; then nothing of it is left. The status is `None` when it
/// was ended. `disposable`: its folder is a copy no other process has business in.
pub fn finish(
    contained: &mut Contained,
    deadline: Instant,
    disposable: Option<&Path>,
) -> Result<Option<ExitStatus>, String> {
    loop {
        match contained.child().try_wait() {
            Ok(Some(status)) => return contained.settle(disposable).map(|()| Some(status)),
            Ok(None) if Instant::now() >= deadline => {
                return contained.end(disposable).map(|()| None);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                let _ = contained.end(disposable);
                return Err(e.to_string());
            }
        }
    }
}
