//! A command and everything it started, ended together.
//!
//! A program that ends may leave others running, in a session of their own too. [`Contained`] ends
//! them and says so only when none is left. They end too when this process ends first, killed or not:
//!
//! - Linux: a small supervisor stands between this process and the command. It adopts whatever
//!   loses its parent (`PR_SET_CHILD_SUBREAPER`), so when it has no child any more, nothing is left.
//!   The kernel tells it when this process ends (`PR_SET_PDEATHSIG`).
//! - Windows: the command starts inside a Job Object, before its first instruction. The system ends
//!   what is in the job when its last handle closes, and only this process has one. This process is
//!   in such a job too: a command is born in it, and ends with this process before it is in its own.
//! - macOS: the kernel numbers processes in the order they start, never uses a number again, and
//!   keeps with each the number of the one that started it, also when that one has ended
//!   (`p_puniqueid`), until it goes on by an exec after that end: then launchd's number stands there,
//!   and only the version of its first parent (`p_orig_ppidversion`) tells that it is not launchd's.
//!   [`family`] looks at every
//!   process there is: the run is over when each one younger than the command is shown to come from
//!   another. The origin of one is lost when the programs between it and the one that started them
//!   ended before a look, as every program that goes to the background does. For those there is
//!   [`mark`]: the command and all it starts hold a port of this process, and when the kernel says
//!   that nobody holds it any more, what still runs is somebody else's. While one does, a process of
//!   lost origin may be the holder or not, so it is not ended: the answer is an error that names it.
//!   A process that cannot be read counts as young, unless it was there before the command, with the
//!   same start. A program with another account's rights (setuid) drops the port, so of a process of
//!   lost origin that is not wholly this account's the port says nothing. One case stays open: such
//!   a program that takes this account again, goes to the background and is met by no look.
//!   A [`guard`] ends the family first, or alone when this process ends before the command.
//! - Other systems give no such proof: nothing is started there.
//!
//! What a service of the system starts when asked (systemd, a container engine) is no child of the
//! command and is not ended.

use std::io;
use std::path::Path;
use std::process::{Child, ExitStatus};
use std::time::{Duration, Instant};

use ragon_safegit::programs::{Given, Started};

/// How long the rest of an ended command may take to end.
const ENDS: Duration = Duration::from_secs(10);

const LEFT: &str = "a process it started could not be ended";

pub struct Contained {
    child: Started,
    #[cfg(target_os = "linux")]
    quiet: std::io::PipeReader,
    #[cfg(windows)]
    job: job::Job,
    #[cfg(target_os = "macos")]
    family: family::Family,
    /// Stops when this is dropped.
    #[cfg(target_os = "macos")]
    guard: guard::Guard,
    /// `None` when every place for one is taken, by runs around this one.
    #[cfg(target_os = "macos")]
    mark: Option<mark::Mark>,
}

impl Contained {
    pub fn child(&mut self) -> &mut Child {
        &mut self.child
    }

    /// Remembers who started whom while the command runs, where the system forgets it.
    fn watch(&mut self) {
        #[cfg(target_os = "macos")]
        self.family.look();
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
    pub fn spawn(cmd: &mut Given) -> io::Result<Self> {
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        // Both ends close at an exec, so the command never holds one.
        let (quiet, says) = io::pipe()?;
        let fd = says.as_raw_fd();
        let runner = std::process::id() as libc::pid_t;
        cmd.configure(|cmd| {
            cmd.process_group(0);
            // SAFETY: `supervise` only makes system calls, which is what a forked child may do.
            unsafe {
                cmd.pre_exec(move || supervisor::supervise(fd, runner));
            }
        });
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
    pub unsafe fn supervise(quiet: c_int, runner: libc::pid_t) -> io::Result<()> {
        unsafe {
            let mut wake: libc::sigset_t = std::mem::zeroed();
            let mut before: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut wake);
            libc::sigaddset(&mut wake, libc::SIGTERM);
            libc::sigaddset(&mut wake, libc::SIGCHLD);
            let own = libc::signal(libc::SIGCHLD, libc::SIG_DFL);
            let term = libc::signal(libc::SIGTERM, libc::SIG_DFL);
            if libc::sigprocmask(libc::SIG_BLOCK, &wake, &mut before) != 0
                || libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0) != 0
                || libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0
            {
                return Err(io::Error::last_os_error());
            }
            // It may have ended before the signal was asked for.
            if libc::getppid() != runner {
                return Err(io::Error::from_raw_os_error(libc::EPIPE));
            }
            let command = libc::fork();
            if command < 0 {
                return Err(io::Error::last_os_error());
            }
            if command == 0 {
                libc::signal(libc::SIGCHLD, own);
                libc::signal(libc::SIGTERM, term);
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

#[cfg(target_os = "macos")]
impl Contained {
    pub fn spawn(cmd: &mut Given) -> io::Result<Self> {
        use std::os::unix::process::CommandExt;
        let before = family::Before::now()?;
        // It is a fork that lives as long as the command: forked while another run's mark is in
        // place, it would hold that mark.
        let guard = mark::without(guard::Guard::start)?;
        let line = guard.line();
        cmd.configure(|cmd| {
            // SAFETY: system calls alone, which is what a forked child may do.
            unsafe {
                cmd.pre_exec(move || {
                    // A session, and so a process group, by which the guard knows its processes.
                    if libc::setsid() < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    guard::announce(line)
                });
            }
        });
        let (child, mark) = mark::Mark::on(|| cmd.spawn());
        let mut child = child?;
        match guard.command() {
            Ok(own) => Ok(Self {
                child,
                family: family::Family::of(own, before),
                mark,
                guard,
            }),
            Err(e) => {
                // SAFETY: the group is the one this command was started in.
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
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

    /// After the command's end: its process group is empty, and every process that runs is shown to
    /// come from another, or nobody holds the mark; or an error. A process of unknown origin that
    /// stands in a `disposable` folder is ended too.
    pub fn settle(&mut self, disposable: Option<&Path>) -> Result<(), String> {
        let group = -(self.child.id() as i32);
        let (child, family, mark) = (&mut self.child, &mut self.family, &self.mark);
        // The guard looks more often than `family` and may know one whose parent that has never met.
        // What it leaves is met below, also when it does not answer.
        self.guard.ask();
        Self::within(|| {
            // It meets the command until that is waited for.
            let _ = child.try_wait();
            self.guard.has_ended()
        });
        let gone = Self::within(|| {
            // SAFETY: the group is the one this command was started in.
            let sent = unsafe { libc::kill(group, libc::SIGKILL) };
            let none = sent != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
            // The first process of the group stays in it until it is waited for, and the answer to
            // a signal is then another one than for an empty group.
            !matches!(child.try_wait(), Ok(None)) && none
        });
        // The system names a folder by its real path.
        let dir = disposable.map(|dir| dir.canonicalize().unwrap_or(dir.to_path_buf()));
        let mut why = LEFT.to_string();
        let proven = Self::within(|| {
            let Some(young) = family.look() else {
                return false;
            };
            let mut others = true;
            for process in &young {
                if process.ours || dir.as_ref().is_some_and(|dir| process.stands_in(dir)) {
                    process.kill();
                    others = false;
                } else {
                    why = format!(
                        "whether it started process {}, which still runs, cannot be known",
                        process.pid
                    );
                    others &= process.keeps_marks();
                }
            }
            // Asked after the look: whatever it did not show has ended too.
            if others && mark.as_ref().is_some_and(mark::Mark::is_free) {
                return true;
            }
            young.is_empty()
        });
        if gone && proven { Ok(()) } else { Err(why) }
    }
}

/// Ends a command's family when it is asked to or when this process ends first, on macOS, which has
/// no signal for that and no job: a forked child that learns who belongs to the command until then.
/// One that has left the command's session, and whose parent ended between two looks, it cannot tell
/// from a stranger.
#[cfg(target_os = "macos")]
mod guard {
    use std::ffi::c_int;
    use std::io::{self, Read, Write};
    use std::os::fd::{AsRawFd, RawFd};
    use std::os::unix::net::UnixStream;
    use std::ptr::null_mut;

    use super::family::unique;
    use super::kin::{Kin, PROCESSES, Seen, System};

    pub struct Guard {
        pub pid: libc::pid_t,
        line: UnixStream,
    }

    impl Guard {
        /// Started before the command, which runs nothing until the guard knows it ([`announce`]).
        pub fn start() -> io::Result<Self> {
            let (own_end, line) = UnixStream::pair()?;
            let on: c_int = 1;
            let size = size_of::<c_int>() as libc::socklen_t;
            let value = (&raw const on).cast();
            // A guard that is gone is an error for the command and not its end.
            // SAFETY: a plain option of this process's own socket.
            if unsafe { libc::setsockopt(line.as_raw_fd(), libc::SOL_SOCKET, libc::SO_NOSIGPIPE, value, size) } != 0 {
                return Err(io::Error::last_os_error());
            }
            // The child must not allocate: it is forked from a process with other threads.
            let mut kin = Kin::with_room(PROCESSES);
            let runner = std::process::id() as libc::pid_t;
            let mut macos = MacOs { runner, command: 0, own: 0, pids: vec![0; PROCESSES] };
            // SAFETY: the child makes system calls only, then `_exit`.
            match unsafe { libc::fork() } {
                -1 => Err(io::Error::last_os_error()),
                0 => unsafe {
                    // What ends the runner's terminal or its group leaves this process alone.
                    libc::setsid();
                    // It holds no pipe open: others wait for their ends.
                    libc::dup2(own_end.as_raw_fd(), 0);
                    for fd in 1..65536 {
                        libc::close(fd);
                    }
                    if macos.meet() {
                        kin.guard(macos.own, &mut macos);
                    }
                    libc::_exit(0)
                },
                pid => Ok(Self { pid, line }),
            }
        }

        /// What the command is to call [`announce`] with.
        pub fn line(&self) -> RawFd {
            self.line.as_raw_fd()
        }

        /// The number of the command, once it runs.
        pub fn command(&self) -> io::Result<u64> {
            let mut own = [0; 8];
            (&self.line).read_exact(&mut own)?;
            Ok(u64::from_ne_bytes(own))
        }

        /// Has the guard end all it knows of the command, and then itself ([`Self::has_ended`]).
        pub fn ask(&self) {
            // A guard that is gone is met by `has_ended`.
            let _ = (&self.line).write_all(&[1]);
            let _ = self.line.set_nonblocking(true);
        }

        /// It says nothing more: its end closes the line.
        pub fn has_ended(&self) -> bool {
            let read = (&self.line).read(&mut [0]);
            !read.is_err_and(|e| matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted))
        }
    }

    /// Tells the guard who the command is and waits until it knows. Both the runner and the guard
    /// may end at any moment: the command then runs not at all, or with a guard that knows it.
    ///
    /// # Safety
    /// Only in the forked command before its exec: system calls alone.
    pub unsafe fn announce(line: RawFd) -> io::Result<()> {
        unsafe {
            let pid = libc::getpid().to_ne_bytes();
            let mut own = [0u8; 8];
            if libc::write(line, pid.as_ptr().cast(), pid.len()) != pid.len() as isize
                || !fill(line, &mut own)
            {
                return Err(io::Error::from_raw_os_error(libc::EPIPE));
            }
            Ok(())
        }
    }

    /// Reads until `to` is full; `false` when the other end is closed first.
    unsafe fn fill(from: RawFd, to: &mut [u8]) -> bool {
        let mut got = 0;
        while got < to.len() {
            let rest = &mut to[got..];
            // SAFETY: the buffer is as long as said.
            match unsafe { libc::read(from, rest.as_mut_ptr().cast(), rest.len()) } {
                n if n > 0 => got += n as usize,
                // SAFETY: the thread's own error number.
                -1 if unsafe { *libc::__error() } == libc::EINTR => {}
                _ => return false,
            }
        }
        true
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: this process's own child, waited for only here.
            unsafe {
                libc::kill(self.pid, libc::SIGKILL);
                while libc::waitpid(self.pid, null_mut(), 0) < 0
                    && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
                {}
            }
        }
    }

    /// System calls alone, nothing allocated.
    struct MacOs {
        runner: libc::pid_t,
        /// The command, which leads a session.
        command: libc::pid_t,
        own: u64,
        pids: Vec<i32>,
    }

    impl MacOs {
        /// Waits for the command and answers it; `false` when there is none.
        unsafe fn meet(&mut self) -> bool {
            let mut pid = [0; 4];
            // SAFETY: the guard's end of the line is its only open file.
            if !unsafe { fill(0, &mut pid) } {
                return false;
            }
            self.command = i32::from_ne_bytes(pid);
            let Some(found) = unique(self.command) else {
                return false;
            };
            self.own = found.id;
            // Once for the command and once for the runner.
            let mut twice = [0; 16];
            twice[..8].copy_from_slice(&found.id.to_ne_bytes());
            twice[8..].copy_from_slice(&found.id.to_ne_bytes());
            // SAFETY: as above. Without an answer the command does not run.
            unsafe { libc::write(0, twice.as_ptr().cast(), twice.len()) };
            true
        }
    }

    impl System for MacOs {
        fn runner_lives(&mut self) -> bool {
            // SAFETY: a plain system call.
            unsafe { libc::getppid() == self.runner }
        }

        fn asked(&mut self) -> bool {
            let mut word = [0u8; 1];
            // SAFETY: the buffer is as long as said. The line is the guard's only open file.
            unsafe { libc::recv(0, word.as_mut_ptr().cast(), 1, libc::MSG_DONTWAIT) == 1 }
        }

        fn now(&mut self, pid: i32) -> Option<u64> {
            unique(pid).map(|found| found.id)
        }

        fn look(&mut self, seen: &mut [Seen]) -> Option<usize> {
            let bytes = size_of_val(self.pids.as_slice()) as c_int;
            // SAFETY: the buffer is as long as said.
            let n = unsafe { libc::proc_listallpids(self.pids.as_mut_ptr().cast(), bytes) };
            let n = usize::try_from(n).ok().filter(|n| *n > 0 && *n < self.pids.len())?;
            let mut met = 0;
            // When another has the command's pid, a session of that number is not the command's.
            let own_session = unique(self.command).is_none_or(|now| now.id == self.own);
            for pid in self.pids[..n].iter().filter(|pid| **pid > 0) {
                if let Some(found) = unique(*pid).filter(|found| found.id >= self.own) {
                    // SAFETY: a plain system call.
                    let in_session = own_session && unsafe { libc::getsid(*pid) } == self.command;
                    seen[met] = Seen { pid: *pid, id: found.id, parent: found.parent, in_session };
                    met += 1;
                }
            }
            Some(met)
        }

        fn kill(&mut self, pid: i32) {
            // SAFETY: a signal to one process, just seen to be of the family.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }

        fn pause(&mut self, milliseconds: u64) {
            let time = libc::timespec { tv_sec: 0, tv_nsec: milliseconds as i64 * 1_000_000 };
            // SAFETY: a plain system call.
            unsafe { libc::nanosleep(&time, null_mut()) };
        }
    }
}

/// What the [`guard`] does, apart from the system it asks. Nothing here allocates after
/// [`Kin::with_room`].
#[cfg(any(target_os = "macos", test))]
mod kin {
    /// The processes of one look, at most.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub const PROCESSES: usize = 16 * 1024;

    /// A process that runs and is no older than the command.
    #[derive(Clone, Copy, Default)]
    pub struct Seen {
        pub pid: i32,
        pub id: u64,
        /// The number of the process that started it.
        pub parent: u64,
        /// It is in the session the command was started in.
        pub in_session: bool,
    }

    pub trait System {
        fn runner_lives(&mut self) -> bool;
        /// The runner wants the family ended now, and waits for it.
        fn asked(&mut self) -> bool;
        /// The number of the process that has this pid now.
        fn now(&mut self, pid: i32) -> Option<u64>;
        /// Writes what runs to `seen` and says how many; `None` when the system did not tell it all.
        fn look(&mut self, seen: &mut [Seen]) -> Option<usize>;
        fn kill(&mut self, pid: i32);
        fn pause(&mut self, milliseconds: u64);
    }

    pub struct Kin {
        seen: Vec<Seen>,
        /// Numbers of the family, each with the last look that met it.
        known: Vec<(u64, u64)>,
        len: usize,
        looks: u64,
    }

    impl Kin {
        /// The family of a command, with room for `processes` at a time.
        pub fn with_room(processes: usize) -> Self {
            // Those of this look and of the one before.
            let known = vec![(0, 0); 2 * processes];
            Self { seen: vec![Seen::default(); processes], known, len: 0, looks: 0 }
        }

        /// Learns who belongs to the command `own` until the runner asks or ends, then ends them all.
        pub fn guard(&mut self, own: u64, system: &mut impl System) {
            self.known[0] = (own, 0);
            self.len = 1;
            while system.runner_lives() && !system.asked() {
                self.look(system);
                system.pause(20);
            }
            // One look can miss what was started during it by a process that ended during it.
            let mut nobody = 0;
            for _ in 0..super::ENDS.as_millis() / 5 {
                match self.look(system) {
                    None => nobody = 0,
                    Some(n) => {
                        let ours = self.seen[..n].iter().filter(|found| self.at(found.id).is_some());
                        let mut met = 0;
                        for found in ours {
                            met += 1;
                            // Its pid may be another's by now.
                            if system.now(found.pid) == Some(found.id) {
                                system.kill(found.pid);
                            }
                        }
                        nobody = if met == 0 { nobody + 1 } else { 0 };
                    }
                }
                if nobody == 2 {
                    break;
                }
                system.pause(5);
            }
        }

        fn at(&self, id: u64) -> Option<usize> {
            self.known[..self.len].iter().position(|(known, _)| *known == id)
        }

        /// Learns from what runs now. `None`: the system did not tell it, and nothing is forgotten.
        fn look(&mut self, system: &mut impl System) -> Option<usize> {
            let n = system.look(&mut self.seen)?;
            self.looks += 1;
            // A process can be listed before the one that started it.
            let mut more = true;
            while more {
                more = false;
                for i in 0..n {
                    let found = self.seen[i];
                    if let Some(at) = self.at(found.id) {
                        self.known[at].1 = self.looks;
                    } else if self.len < self.known.len() && (found.in_session || self.at(found.parent).is_some()) {
                        self.known[self.len] = (found.id, self.looks);
                        self.len += 1;
                        more = true;
                    }
                }
            }
            // What one that is gone had started was met by the look after its last.
            let mut kept = 0;
            for i in 0..self.len {
                if self.known[i].1 + 1 >= self.looks {
                    self.known[kept] = self.known[i];
                    kept += 1;
                }
            }
            self.len = kept;
            Some(n)
        }
    }
}

/// What a command and all it starts carry on macOS, and nobody else.
///
/// The kernel gives a new process the exception ports of the one that starts it and keeps them over
/// an exec, a new session, an empty environment and closed files. A port of this process stands
/// there, for a kind of exception that no system raises any more, only while the command starts.
/// Nothing is ever sent to it: what counts is whether a right to send exists.
#[cfg(target_os = "macos")]
pub(crate) mod mark {
    use std::sync::{Mutex, PoisonError};

    type Port = u32;

    /// The kinds with no use: `EXC_RPC_ALERT`, `EXC_SYSCALL`, `EXC_MACH_SYSCALL`. A run inside a run
    /// takes the next, so that what it starts carries both marks.
    const PLACES: [u32; 3] = [1 << 9, 1 << 7, 1 << 8];
    const EXCEPTION_DEFAULT: i32 = 1;
    const THREAD_STATE_NONE: i32 = 5;
    const RIGHT_SEND: u32 = 0;
    const RIGHT_RECEIVE: u32 = 1;
    const MAKE_SEND: u32 = 20;
    const RECEIVE_STATUS: i32 = 2;

    /// `struct mach_port_status`.
    #[repr(C)]
    #[derive(Default)]
    struct Status {
        counts: [u32; 6],
        send_rights: i32,
        requests: [i32; 2],
        flags: u32,
    }

    unsafe extern "C" {
        static mach_task_self_: Port;
        fn mach_port_allocate(task: Port, right: u32, name: *mut Port) -> i32;
        fn mach_port_insert_right(task: Port, name: Port, right: Port, how: u32) -> i32;
        fn mach_port_mod_refs(task: Port, name: Port, right: u32, delta: i32) -> i32;
        fn mach_port_deallocate(task: Port, name: Port) -> i32;
        fn mach_port_get_attributes(
            task: Port,
            name: Port,
            kind: i32,
            info: *mut Status,
            count: *mut u32,
        ) -> i32;
        fn task_get_exception_ports(
            task: Port,
            mask: u32,
            masks: *mut u32,
            count: *mut u32,
            ports: *mut Port,
            behaviors: *mut i32,
            flavors: *mut i32,
        ) -> i32;
        fn task_set_exception_ports(
            task: Port,
            mask: u32,
            port: Port,
            behavior: i32,
            flavor: i32,
        ) -> i32;
    }

    /// The right to receive at the port.
    pub struct Mark(Port);

    /// Held while a mark is in place, which is the whole process's. What another thread starts in this
    /// moment by other ways carries it too: then it is held for longer, never free too soon.
    static ONE: Mutex<()> = Mutex::new(());

    /// Runs `spawn` while no mark is in place: for a process that is no run's.
    pub fn without<T>(spawn: impl FnOnce() -> T) -> T {
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        spawn()
    }

    impl Mark {
        /// Runs `spawn`; the process it starts carries the mark. Without a free place it has none.
        pub fn on<T>(spawn: impl FnOnce() -> T) -> (T, Option<Self>) {
            let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
            let placed = PLACES.into_iter().find(|place| is_empty(*place));
            let placed = placed.and_then(|place| Some((place, Self::at(place)?)));
            let done = spawn();
            let mark = placed.and_then(|(place, mark)| put(place, 0).then_some(mark));
            (done, mark)
        }

        fn at(place: u32) -> Option<Self> {
            let mut port = 0;
            // SAFETY: a new port of this process; its one right to send goes to the place.
            unsafe {
                let own = mach_task_self_;
                if mach_port_allocate(own, RIGHT_RECEIVE, &mut port) != 0 {
                    return None;
                }
                let mark = Self(port);
                if mach_port_insert_right(own, port, port, MAKE_SEND) != 0 {
                    return None;
                }
                let put = put(place, port);
                mach_port_mod_refs(own, port, RIGHT_SEND, -1);
                put.then_some(mark)
            }
        }

        /// True when no process carries it any more.
        pub fn is_free(&self) -> bool {
            let mut status = Status::default();
            let words = (size_of::<Status>() / size_of::<u32>()) as u32;
            let mut count = words;
            // SAFETY: the system fills at most `count` words of a plain structure.
            let got = unsafe {
                let own = mach_task_self_;
                mach_port_get_attributes(own, self.0, RECEIVE_STATUS, &mut status, &mut count)
            };
            got == 0 && count == words && status.send_rights == 0
        }
    }

    impl Drop for Mark {
        fn drop(&mut self) {
            // SAFETY: the right is this mark's own, given back once.
            unsafe {
                mach_port_mod_refs(mach_task_self_, self.0, RIGHT_RECEIVE, -1);
            }
        }
    }

    fn put(place: u32, port: Port) -> bool {
        // SAFETY: a setting of this process, for a kind of exception that is not raised.
        unsafe {
            let own = mach_task_self_;
            task_set_exception_ports(own, place, port, EXCEPTION_DEFAULT, THREAD_STATE_NONE) == 0
        }
    }

    /// True when nobody uses `place` in this process, a run around it either.
    fn is_empty(place: u32) -> bool {
        // As many as there can be kinds (`EXC_TYPES_COUNT`), and more.
        let (mut masks, mut ports) = ([0u32; 32], [0 as Port; 32]);
        let (mut behaviors, mut flavors) = ([0i32; 32], [0i32; 32]);
        let mut count = masks.len() as u32;
        // SAFETY: each list is as long as said. A right it gives is given back.
        unsafe {
            let own = mach_task_self_;
            let (masks, given) = (masks.as_mut_ptr(), ports.as_mut_ptr());
            let (behaviors, flavors) = (behaviors.as_mut_ptr(), flavors.as_mut_ptr());
            let got =
                task_get_exception_ports(own, place, masks, &mut count, given, behaviors, flavors);
            let mut empty = true;
            for port in ports.into_iter().filter(|port| *port != 0) {
                mach_port_deallocate(own, port);
                empty = false;
            }
            got == 0 && empty
        }
    }
}

/// The processes a command started, on macOS.
#[cfg(target_os = "macos")]
mod family {
    use std::collections::HashMap;
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    /// `struct proc_uniqidentifierinfo`.
    #[repr(C)]
    #[derive(Default)]
    pub struct Unique {
        program: [u8; 16],
        pub id: u64,
        pub parent: u64,
        versions: [i32; 2],
        reserved: [u64; 2],
    }

    /// A process that runs and does not come from another than the command, as far as is known.
    pub struct Process {
        pub pid: i32,
        id: u64,
        /// Shown to be the command or to come from it.
        pub ours: bool,
    }

    /// The processes there were before the command, with the time each began.
    pub struct Before(HashMap<i32, Began>);

    type Began = [u8; 16];

    pub struct Family {
        /// The number of the command.
        own: u64,
        before: Before,
        /// Who started whom, of the processes seen that are younger than the command.
        parents: HashMap<u64, u64>,
    }

    /// Stands for the number of a parent that is not known: no process has it.
    const LOST: u64 = u64::MAX;

    /// The number of the process `pid` and of the one that started it. One that has ended and was
    /// not waited for has them too.
    pub fn unique(pid: i32) -> Option<Unique> {
        const PROC_PIDUNIQIDENTIFIERINFO: i32 = 17;
        const ENDED_TOO: u64 = 1;
        let mut found = Unique::default();
        let size = size_of::<Unique>() as i32;
        let to = (&raw mut found).cast();
        // SAFETY: a plain structure the system fills; its size is passed.
        let got =
            unsafe { libc::proc_pidinfo(pid, PROC_PIDUNIQIDENTIFIERINFO, ENDED_TOO, to, size) };
        (got == size && found.id != 0).then_some(found)
    }

    /// `struct kinfo_proc`.
    type Kinfo = [u64; 81];

    /// What the system says of every process, also of one that is not to be read.
    fn kinfo(pid: i32) -> Option<Kinfo> {
        let mut found: Kinfo = [0; 81];
        let mut size = size_of_val(&found);
        let mut name = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, pid];
        let (names, to) = (name.len() as u32, found.as_mut_ptr().cast());
        // SAFETY: the system fills at most `size` bytes; nothing is set.
        let got = unsafe {
            let none = std::ptr::null_mut();
            libc::sysctl(name.as_mut_ptr(), names, to, &mut size, none, 0)
        };
        (got == 0 && size == size_of_val(&found)).then_some(found)
    }

    /// When the process `pid` began: the first field.
    fn began(pid: i32) -> Option<Began> {
        let found = kinfo(pid)?;
        let mut time = Began::default();
        time[..8].copy_from_slice(&found[0].to_ne_bytes());
        time[8..].copy_from_slice(&found[1].to_ne_bytes());
        Some(time)
    }

    impl Before {
        pub fn now() -> io::Result<Self> {
            let all = all().ok_or_else(|| io::Error::other("the system does not say what runs"))?;
            let known = all.into_iter().filter(|pid| *pid > 0);
            Ok(Self(
                known.filter_map(|pid| Some((pid, began(pid)?))).collect(),
            ))
        }

        /// True for a process that ran before the command and not for a later one of its pid.
        fn holds(&self, pid: i32) -> bool {
            let was = self.0.get(&pid);
            was.is_some() && began(pid).as_ref() == was
        }
    }

    /// Every process there is at one moment.
    fn all() -> Option<Vec<i32>> {
        let mut pids = vec![0i32; 4096];
        loop {
            let bytes = i32::try_from(pids.len() * size_of::<i32>()).ok()?;
            // SAFETY: the buffer is as long as said.
            let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
            let n = usize::try_from(n).ok().filter(|n| *n > 0)?;
            if n < pids.len() {
                pids.truncate(n);
                return Some(pids);
            }
            pids.resize(pids.len() * 2, 0);
        }
    }

    impl Family {
        /// Of the command with the number `own`.
        pub fn of(own: u64, before: Before) -> Self {
            Self { own, before, parents: HashMap::new() }
        }

        /// The processes that may come from the command. One of them may have ended before it was
        /// looked at, and what it had started may be missing: only an empty list says it all.
        pub fn look(&mut self) -> Option<Vec<Process>> {
            const LAUNCHD: i32 = 1;
            let launchd = unique(LAUNCHD).map(|found| found.versions[0]);
            let mut young = Vec::new();
            let mut unread = Vec::new();
            for pid in all()?.into_iter().filter(|pid| *pid > 0) {
                match unique(pid) {
                    Some(found) if found.id >= self.own => {
                        // What was seen first stays true. Launchd stands for a lost one, unless it
                        // is shown to have started the process.
                        let lost = found.parent == 1 && Some(found.versions[1]) != launchd;
                        let parent = if lost { LOST } else { found.parent };
                        let known = self.parents.entry(found.id).or_insert(parent);
                        if *known == LOST {
                            *known = parent;
                        }
                        young.push((pid, found.id));
                    }
                    Some(_) => {}
                    // It cannot be of the command when it was there before.
                    None if self.before.holds(pid) => {}
                    None => unread.push(Process {
                        pid,
                        id: 0,
                        ours: false,
                    }),
                }
            }
            let of_unknown = |(pid, id): (i32, u64)| {
                let mut at = id;
                while at > self.own {
                    match self.parents.get(&at) {
                        Some(parent) => at = *parent,
                        None => break,
                    }
                }
                // Started before the command, or by one that was.
                (at >= self.own).then_some(Process {
                    pid,
                    id,
                    ours: at == self.own,
                })
            };
            let found = young.into_iter().filter_map(of_unknown);
            Some(found.chain(unread).collect())
        }
    }

    impl Process {
        /// True when it has this account's rights and no other's: it is no program that drops a
        /// mark by taking others.
        pub fn keeps_marks(&self) -> bool {
            /// `P_SUGID`: its rights changed since its program started.
            const CHANGED: u32 = 0x100;
            // `kp_proc.p_flag`, `e_ucred.cr_uid`, then real and saved in `e_pcred`.
            let Some(found) = kinfo(self.pid) else {
                return false;
            };
            let word = |at: usize| (found[at / 8] >> (at % 8 * 8)) as u32;
            // SAFETY: a plain question.
            let own = unsafe { libc::getuid() };
            word(32) & CHANGED == 0
                && [word(420), word(392), word(396)] == [own; 3]
                && word(400) == word(404)
        }

        pub fn kill(&self) {
            // Its pid may be another's by now.
            if unique(self.pid).is_some_and(|now| now.id == self.id) {
                // SAFETY: a signal to one process.
                unsafe {
                    libc::kill(self.pid, libc::SIGKILL);
                }
            }
        }

        /// True when its current folder is `dir` or lies in it.
        pub fn stands_in(&self, dir: &Path) -> bool {
            // SAFETY: a plain structure the system fills; its size is passed.
            let mut at: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
            let size = size_of::<libc::proc_vnodepathinfo>() as i32;
            let kind = libc::PROC_PIDVNODEPATHINFO;
            // SAFETY: as above.
            let got = unsafe { libc::proc_pidinfo(self.pid, kind, 0, (&raw mut at).cast(), size) };
            let path = at.pvi_cdir.vip_path.as_flattened().iter();
            let path: Vec<u8> = path.take_while(|c| **c != 0).map(|c| *c as u8).collect();
            got == size && Path::new(std::ffi::OsStr::from_bytes(&path)).starts_with(dir)
        }
    }
}

#[cfg(all(unix, not(target_os = "linux"), not(target_os = "macos")))]
impl Contained {
    pub fn spawn(_cmd: &mut Given) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this system does not show that all a command started has ended",
        ))
    }

    pub fn end(&mut self, _disposable: Option<&Path>) -> Result<(), String> {
        Err(LEFT.into())
    }

    pub fn settle(&mut self, _disposable: Option<&Path>) -> Result<(), String> {
        Err(LEFT.into())
    }
}

#[cfg(windows)]
impl Contained {
    /// The command, which runs nothing before it is in its job.
    fn suspended(cmd: &mut Given) -> io::Result<Started> {
        use std::os::windows::process::CommandExt;
        const CREATE_SUSPENDED: u32 = 0x4;
        cmd.configure(|cmd| {
            cmd.creation_flags(CREATE_SUSPENDED);
        });
        job::hold_this_process()?;
        cmd.spawn()
    }

    pub fn spawn(cmd: &mut Given) -> io::Result<Self> {
        let mut child = Self::suspended(cmd)?;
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
    use std::sync::{Mutex, PoisonError};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(
            job: *mut c_void,
            class: i32,
            info: *const c_void,
            size: u32,
        ) -> i32;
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
        fn GetCurrentProcess() -> *mut c_void;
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

    /// `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`.
    #[repr(C)]
    #[derive(Default)]
    struct Limits {
        times: [i64; 2],
        flags: u32,
        working_set: [usize; 2],
        active_processes: u32,
        affinity: usize,
        classes: [u32; 2],
        io: [u64; 6],
        memory: [usize; 4],
    }
    #[cfg(target_pointer_width = "64")]
    const _: () = assert!(size_of::<Limits>() == 144);

    pub struct Job(*mut c_void);

    /// Puts this process in a job that ends with it, once. All it starts from then on is born there.
    pub fn hold_this_process() -> io::Result<()> {
        static HELD: Mutex<bool> = Mutex::new(false);
        let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
        if !*held {
            // SAFETY: the handle of this process is always there.
            let job = Job::with(unsafe { GetCurrentProcess() })?;
            // Closing it would end this process: the system does that after its end.
            std::mem::forget(job);
            *held = true;
        }
        Ok(())
    }

    impl Job {
        /// A job around a child that was started suspended, which then runs.
        pub fn around(child: &Child) -> io::Result<Self> {
            let process = child.as_raw_handle();
            let job = Self::with(process)?;
            // SAFETY: the child's handle lives as long as `child`.
            if unsafe { NtResumeProcess(process) } < 0 {
                return Err(io::Error::other("it could not be started in its job"));
            }
            Ok(job)
        }

        /// A job that holds `process` and ends with its handle.
        fn with(process: *mut c_void) -> io::Result<Self> {
            // SAFETY: an unnamed job with default attributes; the caller has the process open.
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let job = Self(handle);
                // This process has the only handle: when it ends, the system ends the job.
                const EXTENDED_LIMITS: i32 = 9;
                const KILL_ON_JOB_CLOSE: u32 = 0x2000;
                let limits = Limits { flags: KILL_ON_JOB_CLOSE, ..Limits::default() };
                let size = size_of::<Limits>() as u32;
                let info = (&raw const limits).cast();
                if SetInformationJobObject(handle, EXTENDED_LIMITS, info, size) == 0 {
                    return Err(io::Error::last_os_error());
                }
                if AssignProcessToJobObject(handle, process) == 0 {
                    return Err(io::Error::last_os_error());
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

/// Runs `cmd` to its end, cancellation or `deadline`; then nothing of it is left. The status is `None` when it
/// was ended. `disposable`: its folder is a copy no other process has business in.
pub fn finish(
    contained: &mut Contained,
    deadline: Instant,
    disposable: Option<&Path>,
    cancelled: impl Fn() -> bool,
) -> Result<Option<ExitStatus>, String> {
    let mut next = Instant::now();
    loop {
        if Instant::now() >= next {
            contained.watch();
            next = Instant::now() + Duration::from_millis(100);
        }
        match contained.child().try_wait() {
            Ok(Some(status)) => return contained.settle(disposable).map(|()| Some(status)),
            Ok(None) if cancelled() || Instant::now() >= deadline => {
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

#[cfg(test)]
mod tests {
    use super::kin::{Kin, Seen, System};
    use std::ops::Range;

    const COMMAND: u64 = 100;

    /// One that runs from a moment to another, if it is not ended.
    struct Runs {
        id: u64,
        parent: u64,
        in_session: bool,
        when: Range<u32>,
    }

    fn runs(id: u64, parent: u64, when: Range<u32>) -> Runs {
        Runs { id, parent, in_session: false, when }
    }

    /// A system whose clock moves one step at each pause.
    #[derive(Default)]
    struct Played {
        processes: Vec<Runs>,
        now: u32,
        runner_ends: u32,
        /// When the runner asks for the end of the family, if it does.
        asks: Option<u32>,
        /// A process that has ended since it was looked at, and the one that has its pid now.
        taken: Option<(u64, u64)>,
        /// When the system tells nothing.
        silent: Range<u32>,
        /// A process that one look misses, and when.
        missed: Option<(u64, u32)>,
        ended: Vec<u64>,
    }

    impl Played {
        fn lives(&self, process: &Runs) -> bool {
            process.when.contains(&self.now) && !self.ended.contains(&process.id)
        }

        /// Which of the processes still run after the guard has done its work.
        fn left(mut self, room: usize) -> Vec<u64> {
            Kin::with_room(room).guard(COMMAND, &mut self);
            self.processes.iter().filter(|p| self.lives(p)).map(|p| p.id).collect()
        }
    }

    impl System for Played {
        fn runner_lives(&mut self) -> bool {
            self.now < self.runner_ends
        }
        fn asked(&mut self) -> bool {
            self.asks.is_some_and(|at| self.now >= at)
        }
        fn now(&mut self, pid: i32) -> Option<u64> {
            let id = pid as u64;
            Some(self.taken.filter(|(gone, _)| *gone == id).map_or(id, |(_, now)| now))
        }
        fn look(&mut self, seen: &mut [Seen]) -> Option<usize> {
            if self.silent.contains(&self.now) {
                return None;
            }
            let missed = |p: &Runs| self.missed == Some((p.id, self.now));
            let met = self.processes.iter().filter(|p| self.lives(p) && !missed(p));
            let met = met.map(|p| Seen { pid: p.id as i32, id: p.id, parent: p.parent, in_session: p.in_session });
            Some(met.zip(seen).map(|(from, to)| *to = from).count())
        }
        fn kill(&mut self, pid: i32) {
            let id = System::now(self, pid).unwrap();
            self.ended.push(id);
        }
        fn pause(&mut self, _milliseconds: u64) {
            self.now += 1;
        }
    }

    /// The command waits for its guard, so the guard is the older one.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_guard_is_there_before_the_command() {
        let mut cmd = ragon_safegit::programs::given("/bin/sleep").unwrap();
        cmd.args(["30"]);
        let mut contained = super::Contained::spawn(&mut cmd).unwrap();
        let id = |pid| super::family::unique(pid).unwrap().id;
        let (guard, command) = (contained.guard.pid, contained.child.id() as i32);
        assert!(id(guard) < id(command));
        contained.end(None).unwrap();
    }

    /// The runner has not looked at what runs while the middle process was there; the guard has.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_run_ends_with_one_that_the_guard_alone_knows() {
        let leaf = "if (!fork) { POSIX::setsid(); sleep 30; exit }";
        let middle = format!("if (!fork) {{ {leaf} select(undef, undef, undef, 0.5); exit }}");
        let mut cmd = ragon_safegit::programs::given("/usr/bin/perl").unwrap();
        cmd.args(["-MPOSIX", "-e", &format!("{middle} wait; sleep 30")]);
        let mut contained = super::Contained::spawn(&mut cmd).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(2));
        assert_eq!(contained.end(None), Ok(()));
    }

    /// The runner is killed when it has started the command and not yet put it in its job.
    #[cfg(windows)]
    #[test]
    fn a_command_outside_its_job_ends_with_its_runner() {
        use std::io::{BufRead, BufReader, Read};
        use std::process::{Command, Stdio};
        use std::time::Duration;

        const TEST: &str = "contain::tests::a_command_outside_its_job_ends_with_its_runner";
        const ROLE: &str = "RAGON_TEST_OUTSIDE_ITS_JOB";
        let exe = std::env::current_exe().unwrap();
        if std::env::var_os(ROLE).is_some() {
            let mut cmd = ragon_safegit::programs::given(&exe).unwrap();
            let child = super::Contained::suspended(&mut cmd).unwrap();
            println!("\nstarted {}", child.id());
            std::thread::sleep(Duration::from_secs(60));
            return;
        }
        let mut runner = Command::new(exe)
            .args(["--exact", TEST, "--nocapture"])
            .env(ROLE, "runner")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = BufReader::new(runner.stdout.take().unwrap());
        let mut line = String::new();
        while !line.starts_with("started ") {
            line.clear();
            assert_ne!(said.read_line(&mut line).unwrap(), 0, "the runner started nothing");
        }
        runner.kill().unwrap();
        runner.wait().unwrap();
        // The command has the runner's output too: it is closed when both are gone.
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || tell.send(said.read_to_end(&mut Vec::new()).is_ok()));
        let gone = told.recv_timeout(Duration::from_secs(10)).is_ok();
        if !gone {
            let pid = line["started ".len()..].trim();
            let _ = Command::new("taskkill").args(["/f", "/pid", pid]).status();
        }
        assert!(gone, "the command outlived its runner");
    }

    const ALWAYS: Range<u32> = 0..u32::MAX;

    #[test]
    fn the_guard_ends_the_family_when_the_runner_asks() {
        // The parent of 102 ended long before, and the runner lives on.
        let processes = vec![runs(COMMAND, 1, ALWAYS), runs(101, COMMAND, 1..4), runs(102, 101, 3..u32::MAX)];
        let mut played = Played { processes, runner_ends: 1000, asks: Some(9), ..Played::default() };
        Kin::with_room(16).guard(COMMAND, &mut played);
        assert!(played.now < 100, "it waited for the runner's end");
        assert_eq!(played.ended, [COMMAND, 102]);
    }

    #[test]
    fn the_guard_leaves_one_alone_that_has_the_pid_of_an_ended_one() {
        let processes = vec![runs(COMMAND, 1, 0..3), runs(101, COMMAND, 1..4), runs(500, 7, ALWAYS)];
        let played = Played { processes, runner_ends: 3, taken: Some((101, 500)), ..Played::default() };
        assert_eq!(played.left(16), [500]);
    }

    /// The limit the guard has: nothing says that 102 came from the command, so it is not ended.
    /// When the runner lives, [`super::Contained::settle`] meets it and gives an error.
    #[test]
    fn one_whose_parent_no_look_met_is_taken_for_a_stranger() {
        let processes = vec![runs(COMMAND, 1, ALWAYS), runs(102, 101, 2..u32::MAX)];
        let played = Played { processes, runner_ends: 9, ..Played::default() };
        assert_eq!(played.left(16), [102]);
    }

    #[test]
    fn the_guard_knows_one_whose_parent_ended_before_the_runner() {
        // 102 is listed before 101, and there is one look that meets both.
        let processes = vec![runs(COMMAND, 1, ALWAYS), runs(102, 101, 3..u32::MAX), runs(101, COMMAND, 1..4)];
        let played = Played { processes, runner_ends: 9, ..Played::default() };
        assert_eq!(played.left(16), [0; 0]);
    }

    #[test]
    fn the_guard_knows_one_of_the_commands_session_without_its_parent() {
        let mut orphan = runs(102, 101, ALWAYS);
        orphan.in_session = true;
        let played = Played { processes: vec![orphan], runner_ends: 3, ..Played::default() };
        assert_eq!(played.left(16), [0; 0]);
    }

    #[test]
    fn a_system_that_does_not_answer_is_asked_again() {
        let processes = vec![runs(COMMAND, 1, ALWAYS), runs(101, COMMAND, ALWAYS)];
        let played = Played { processes, runner_ends: 3, silent: 3..8, ..Played::default() };
        assert_eq!(played.left(16), [0; 0]);
    }

    #[test]
    fn one_look_that_meets_nobody_is_not_the_end() {
        // It was started while the processes were being looked at.
        let processes = vec![runs(COMMAND, 1, 0..3), runs(101, COMMAND, 2..u32::MAX)];
        let played = Played { processes, runner_ends: 3, missed: Some((101, 3)), ..Played::default() };
        assert_eq!(played.left(16), [0; 0]);
    }

    #[test]
    fn a_long_run_leaves_room_for_the_last_process() {
        let mut processes = vec![runs(COMMAND, 1, ALWAYS)];
        processes.extend((0..40).map(|i| runs(101 + u64::from(i), COMMAND, i..i + 1)));
        processes.push(runs(151, COMMAND, 41..46));
        processes.push(runs(152, 151, 44..u32::MAX));
        let played = Played { processes, runner_ends: 50, ..Played::default() };
        assert_eq!(played.left(8), [0; 0]);
    }

    #[test]
    fn the_guard_leaves_others_alone() {
        let processes = vec![runs(COMMAND, 1, ALWAYS), runs(101, 7, ALWAYS), runs(103, 101, ALWAYS)];
        let played = Played { processes, runner_ends: 3, ..Played::default() };
        assert_eq!(played.left(16), [101, 103]);
    }
}
