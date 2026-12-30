//! The program of an Admin job, and what ends it.
//!
//! `ragon admin-exec --job <id>` is the job's runner: it starts the job's program (`--work <id>`) in a
//! boundary that only the runner holds, and it alone ends what is in there. A cancel asks the runner
//! for that with a file, so no process number is looked up or signalled by anybody who does not hold
//! that process. The number that `spawn_detached_job` writes down is read only while no runner has
//! begun, and its process is signalled only once it is held (job_process.rs).
//!
//! - Windows: a Job Object. Whatever the program starts is in it, and none can leave.
//! - Linux: the runner is the parent of the program, and becomes the parent of each process below it
//!   whose own parent ends. A child keeps its number until its parent has waited for it, so a signal
//!   reaches that child or nobody. All have ended when the system says that no child is left.
//! - macOS has neither. The program leads a process group whose number is its own until the runner has
//!   waited for it. A process that left the group cannot be found, and the answer to a cancel says so.
//!
//! Whether a runner or its program runs is asked of the lock each holds on a file while it lives. A
//! program whose runner is gone ends itself and its group; on Windows the system does that.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::Command;
#[cfg(windows)]
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[cfg(unix)]
use unix::Inside;
#[cfg(windows)]
use windows::Inside;

/// How long the job's processes have to end by themselves, and then to be gone.
const WAIT: Duration = Duration::from_secs(5);
/// How long a runner has to answer a cancel: it ends within twice [`WAIT`].
const ANSWER: Duration = Duration::from_secs(20);
const LOOK: Duration = Duration::from_millis(50);

/// What became of the job's processes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Outcome {
    /// All of them were ended.
    Ended,
    /// The program was ended with its group. This system does not find a process that left the group.
    GroupEnded,
    /// The program was ended; these still run.
    Left(String),
    /// The program has ended. Whether what it started has ended could not be read, for this reason.
    Unknown(String),
    /// The runner and the program no longer ran. Nothing was ended.
    Gone,
    /// No runner has begun, or one of a version before this one. Nothing was ended.
    Unproven,
}

impl Outcome {
    /// What the cancel did, as the page says it.
    pub(super) fn did(&self) -> String {
        match self {
            Self::Ended => "Its program was stopped.".into(),
            Self::GroupEnded => "Its program was stopped. A process that the program put in a group of its own cannot be found on this system.".into(),
            Self::Left(which) => format!("Its program was stopped, but something it started still runs: {which}."),
            Self::Unknown(why) => format!("Its program has ended, but whether what it started has ended could not be read: {why}."),
            // Windows ends what the runner held when the runner is gone.
            Self::Gone if cfg!(windows) => "Its program no longer ran, so nothing was stopped.".into(),
            Self::Gone => "Its program no longer ran, so nothing was stopped. Something it started may still run.".into(),
            Self::Unproven => "This node could not tell which program runs it, so nothing was stopped. If it still runs, it goes on until it has finished.".into(),
        }
    }
}

/// The files of one job, all beside its record.
pub(super) struct Files {
    folder: PathBuf,
    id: String,
}

impl Files {
    pub(super) fn new(folder: PathBuf, id: &str) -> Self {
        Self { folder, id: id.into() }
    }

    fn path(&self, kind: &str) -> PathBuf {
        self.folder.join(format!("{}.{kind}", self.id))
    }

    /// Opens one of the files whose lock tells who lives: `run` the runner, `work` its program,
    /// `cancel` the one cancel that is under way.
    fn open(&self, kind: &str) -> io::Result<File> {
        std::fs::create_dir_all(&self.folder)?;
        OpenOptions::new().write(true).create(true).truncate(false).open(self.path(kind))
    }

    fn answer(&self) -> io::Result<Option<Result<Outcome, String>>> {
        match std::fs::read(self.path("stopped")) {
            Ok(text) => Ok(Some(serde_json::from_slice(&text)?)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }
    }

    fn write(&self, kind: &str, text: &[u8]) -> io::Result<()> {
        super::native_runner::atomic_write_bytes(&self.path(kind), text)
    }

    fn remove(&self, kind: &str) {
        let _ = std::fs::remove_file(self.path(kind));
    }

    /// Holds the runner, worker and cancellation locks only when all three are free.
    pub(super) fn try_hold_idle(&self) -> io::Result<Option<[File; 3]>> {
        let locks = [self.open("cancel")?, self.open("run")?, self.open("work")?];
        for lock in &locks {
            if !free(lock)? {
                return Ok(None);
            }
        }
        Ok(Some(locks))
    }
}

/// Whether nobody holds the lock of `file`; it is this caller's then.
fn free(file: &File) -> io::Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(err)) => Err(err),
    }
}

// ---- The runner -------------------------------------------------------------------------------

/// A job that was run. While this lives a cancel waits: it is to see what the runner writes last.
pub(super) struct Ran {
    /// The exit code of the program; None when it did not run, or a cancel stopped it.
    pub(super) code: Option<i32>,
    _lock: File,
}

/// Runs `program` as the job until it has ended or a cancel stopped it. `open` is asked whether the job
/// is still to run, once a cancel can find this runner.
pub(super) fn run(files: &Files, open: impl FnOnce() -> bool, program: Command) -> io::Result<Ran> {
    #[cfg(unix)]
    // SAFETY: plain integers. It fails in a process that leads its session, whose group is its own already.
    unsafe {
        libc::setpgid(0, 0);
    }
    let mut lock = files.open("run")?;
    lock.lock()?;
    // A cancel makes the file too; only a runner writes in it.
    lock.write_all(b"1")?;
    if !open() {
        return Ok(Ran { code: None, _lock: lock });
    }
    let mut inside = Inside::start(program, &lock)?;
    loop {
        if let Some(code) = inside.ended() {
            return Ok(Ran { code: Some(code), _lock: lock });
        }
        if files.path("stop").exists() {
            files.remove("stop");
            let answer = stop(&mut inside, WAIT);
            // Without an answer the cancel says that it does not know.
            let _ = files.write("stopped", &serde_json::to_vec(&answer)?);
            if answer.is_ok() {
                return Ok(Ran { code: None, _lock: lock });
            }
        }
        std::thread::sleep(LOOK);
    }
}

/// Windows ends the Job Object when the runner exits. The worker only records that it lives.
#[cfg(windows)]
pub(super) fn begin(files: &Files) -> io::Result<File> {
    let lock = files.open("work")?;
    lock.lock()?;
    Ok(lock)
}

/// Accept only the locked file description inherited from this job's runner. Create a fresh
/// session before dispatch so the runner-loss watchdog can reach only this worker's group.
#[cfg(unix)]
pub(super) fn begin(files: &Files) -> io::Result<File> {
    use std::os::fd::{AsFd, AsRawFd};
    use std::os::unix::fs::MetadataExt;

    let runner = files.open("run")?;
    let inherited = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let (expected, supplied) = (runner.metadata()?, inherited.metadata()?);
    if (expected.dev(), expected.ino()) != (supplied.dev(), supplied.ino())
        || free(&runner)?
        || !free(&inherited)?
    {
        return Err(io::Error::other("the worker was not started by this job's runner"));
    }

    let lock = files.open("work")?;
    if !free(&lock)? {
        return Err(io::Error::other("the job already has a worker"));
    }
    // SAFETY: setsid has no arguments. A process already leading a group must refuse.
    if unsafe { libc::setsid() } < 0 {
        return Err(io::Error::last_os_error());
    }
    // Give back the runner's lock after acquiring the worker lock. Commands inherit empty stdin.
    let null = File::open("/dev/null")?;
    // SAFETY: dup2 replaces this worker's stdin with the open null device.
    if unsafe { libc::dup2(null.as_raw_fd(), libc::STDIN_FILENO) } < 0 {
        return Err(io::Error::last_os_error());
    }
    drop(inherited);
    if free(&runner)? {
        return Err(io::Error::other("the job's runner has ended"));
    }
    std::thread::spawn(move || {
        while !free(&runner).unwrap_or(false) {
            std::thread::sleep(LOOK);
        }
        // SAFETY: this worker created the session and still leads its first group.
        unsafe { libc::kill(0, libc::SIGKILL) };
    });
    Ok(lock)
}

/// What the runner holds the job's processes in.
trait Boundary {
    /// What it means that nothing is left in it.
    const EMPTY: Outcome;
    /// Asks everything in it to end, or ends it (`hard`). False when this system has no such request.
    fn signal(&mut self, hard: bool) -> io::Result<bool>;
    /// The exit code of the program itself once it has ended.
    fn ended(&mut self) -> Option<i32>;
    /// What still runs in it.
    fn left(&mut self) -> io::Result<Vec<String>>;
}

/// Ends everything in the boundary; an error when the program itself still runs.
fn stop<B: Boundary>(inside: &mut B, wait: Duration) -> Result<Outcome, String> {
    let (mut problem, mut left) = (None, Ok(Vec::new()));
    for hard in [false, true] {
        match inside.signal(hard) {
            Ok(false) => continue,
            Ok(true) => {}
            Err(err) => problem = Some(err),
        }
        let until = Instant::now() + wait;
        loop {
            left = inside.left();
            if inside.ended().is_some() && left.as_ref().is_ok_and(Vec::is_empty) {
                return Ok(B::EMPTY);
            }
            if Instant::now() >= until {
                break;
            }
            std::thread::sleep(LOOK / 2);
            // What was started since then; the request to end is made only once.
            if hard && let Err(err) = inside.signal(true) {
                problem = Some(err);
            }
        }
    }
    let why = problem.map_or_else(|| "it did not end in time".to_string(), |err| err.to_string());
    if inside.ended().is_none() {
        return Err(why);
    }
    Ok(match left {
        Ok(left) if left.is_empty() => B::EMPTY,
        Ok(left) => Outcome::Left(format!("{} ({why})", left.join(", "))),
        Err(err) => Outcome::Unknown(err.to_string()),
    })
}

// ---- The cancel -------------------------------------------------------------------------------

/// What a cancel came to. While this lives no other cancel of the job begins, and where no runner ran
/// none begins either: it is to see the mark on the record first.
pub(super) struct Ending {
    pub(super) outcome: Outcome,
    files: Option<Files>,
    _held: Vec<File>,
}

impl Ending {
    #[cfg(test)]
    pub(super) fn of(outcome: Outcome) -> Self {
        Self { outcome, files: None, _held: Vec::new() }
    }

    /// The mark is on the record: the answer of the runner has been used.
    pub(super) fn marked(self) {
        if let Some(files) = &self.files {
            files.remove("stop");
            files.remove("stopped");
        }
    }
}

/// Ends the job of these files. An error, as a sentence, when it runs on or may do so.
pub(super) fn end(files: Files) -> Result<Ending, String> {
    let unread = |err: io::Error| format!("The job may still run: whether its program runs could not be read ({err}).");
    let runs = |why: &str| format!("The job still runs, because its program could not be stopped: {why}.");
    let one = files.open("cancel").map_err(unread)?;
    one.lock().map_err(unread)?;
    let (run, work) = (files.open("run").map_err(unread)?, files.open("work").map_err(unread)?);
    let until = Instant::now() + ANSWER;
    let mut asked = false;
    loop {
        // Read after the lock: a runner writes its answer before it lets go.
        let gone = free(&run).map_err(unread)?;
        let gap = match files.answer() {
            Ok(Some(Ok(outcome))) => return Ok(Ending { outcome, files: Some(files), _held: vec![one, run] }),
            Ok(Some(Err(why))) if asked => {
                files.remove("stopped");
                return Err(runs(&why));
            }
            Err(err) => Some(format!("the answer of its runner could not be read ({err})")),
            _ => None,
        };
        if gone && free(&work).map_err(unread)? {
            let begun = run.metadata().map_err(unread)?.len() > 0;
            let outcome = match (asked, begun, gap) {
                (false, false, _) => Outcome::Unproven,
                (_, _, Some(why)) => Outcome::Unknown(why),
                // A worker checking its dead runner can briefly hold the run lock. If the
                // request is still in place, no runner took it and nothing was stopped by it.
                (_, true, None) if !asked || files.path("stop").is_file() => Outcome::Gone,
                _ => Outcome::Unknown("its runner ended without an answer".into()),
            };
            return Ok(Ending { outcome, files: Some(files), _held: vec![one, run, work] });
        }
        if let Some(why) = gap {
            if !gone {
                files.remove("stopped");
            }
            return Err(format!("The job may still run: {why}."));
        }
        if gone {
            // The program looks for its runner and ends itself when that lock is free.
            run.unlock().map_err(unread)?;
        } else if !asked {
            // An answer to an earlier cancel that nobody waited for.
            files.remove("stopped");
            files.write("stop", b"").map_err(|err| runs(&format!("the request could not be written ({err})")))?;
            asked = true;
        }
        if Instant::now() >= until {
            files.remove("stop");
            return Err(runs("it did not answer"));
        }
        std::thread::sleep(LOOK / 2);
    }
}

#[cfg(unix)]
mod unix {
    use std::process::Child;

    use super::*;

    /// The program, which leads its own group, and what it started. The program is waited for last: until
    /// then the number of the group is nobody else's.
    pub(super) struct Inside {
        program: Child,
        group: libc::pid_t,
        code: Option<i32>,
        /// The program was waited for: the number of the group may be another's.
        released: bool,
    }

    impl Inside {
        pub(super) fn start(mut program: Command, runner: &File) -> io::Result<Self> {
            #[cfg(target_os = "linux")]
            // SAFETY: plain integers.
            if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } != 0 {
                return Err(io::Error::last_os_error());
            }
            let program = program.stdin(runner.try_clone()?).spawn()?;
            let group = libc::pid_t::try_from(program.id()).map_err(io::Error::other)?;
            Ok(Self { program, group, code: None, released: false })
        }

        fn release(&mut self) -> io::Result<()> {
            self.program.wait()?;
            self.released = true;
            Ok(())
        }
    }

    fn sent(target: libc::pid_t, number: libc::c_int) -> io::Result<()> {
        // SAFETY: plain integers; the callers hold what the number names.
        if unsafe { libc::kill(target, number) } == 0 {
            return Ok(());
        }
        match io::Error::last_os_error() {
            // Before the worker establishes its session its group does not exist. The runner
            // still owns the unreaped child with that number and can stop it during startup.
            err if err.raw_os_error() == Some(libc::ESRCH) && target < 0 => sent(-target, number),
            err if err.raw_os_error() == Some(libc::ESRCH) => Ok(()),
            err => Err(err),
        }
    }

    /// How a process is named to the person.
    fn named(pid: libc::pid_t, owner: Option<libc::uid_t>) -> String {
        // SAFETY: no arguments, cannot fail.
        match owner == Some(unsafe { libc::geteuid() }) {
            true => format!("process {pid}"),
            false => format!("process {pid} of another account"),
        }
    }

    impl Boundary for Inside {
        const EMPTY: Outcome = if cfg!(target_os = "linux") { Outcome::Ended } else { Outcome::GroupEnded };

        fn signal(&mut self, hard: bool) -> io::Result<bool> {
            let number = if hard { libc::SIGKILL } else { libc::SIGTERM };
            // On macOS a group of ended processes only is refused; what is left is listed after this.
            let group = if self.released { Ok(()) } else { sent(-self.group, number) };
            #[cfg(target_os = "linux")]
            for one in linux::children()?.iter().filter(|one| one.pid != self.group && one.group != self.group) {
                sent(one.pid, number)?;
            }
            group.map(|()| true)
        }

        fn ended(&mut self) -> Option<i32> {
            if self.code.is_none() {
                let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
                // SAFETY: a valid out pointer to zeroed plain data; WNOWAIT leaves the child to be waited for.
                let info = unsafe {
                    let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
                    if libc::waitid(libc::P_PID, self.group as libc::id_t, info.as_mut_ptr(), flags) != 0 {
                        return None;
                    }
                    info.assume_init()
                };
                // SAFETY: filled by `waitid`, or still zero when the program runs.
                if unsafe { info.si_pid() } == self.group {
                    // SAFETY: as above.
                    let status = unsafe { info.si_status() };
                    self.code = Some(if info.si_code == libc::CLD_EXITED { status } else { 128 + status });
                }
            }
            self.code
        }

        #[cfg(target_os = "linux")]
        fn left(&mut self) -> io::Result<Vec<String>> {
            let left: Vec<_> = linux::below()?.into_iter().map(|one| named(one.pid, one.owner)).collect();
            if !left.is_empty() || self.ended().is_none() {
                return Ok(left);
            }
            if !self.released {
                self.release()?;
            }
            // The list is no proof: a process may have been started while it was read.
            match linux::wait_for_ended()? {
                true => Ok(left),
                false => Err(io::Error::other("a process that it started is not in the list of processes")),
            }
        }

        #[cfg(not(target_os = "linux"))]
        fn left(&mut self) -> io::Result<Vec<String>> {
            // Twice: a process may have been started while the list was read.
            for _ in 0..2 {
                let left = macos::members(self.group)?;
                if !left.is_empty() {
                    return Ok(left.into_iter().map(|(pid, owner)| named(pid, owner)).collect());
                }
            }
            if self.ended().is_some() && !self.released {
                self.release()?;
            }
            Ok(Vec::new())
        }
    }

    impl Drop for Inside {
        fn drop(&mut self) {
            if self.ended().is_some() && !self.released {
                let _ = self.release();
            }
        }
    }

    #[cfg(target_os = "linux")]
    mod linux {
        use super::*;

        pub(super) struct One {
            pub(super) pid: libc::pid_t,
            pub(super) group: libc::pid_t,
            pub(super) owner: Option<libc::uid_t>,
            parent: libc::pid_t,
            ended: bool,
        }

        /// One process; None when there is none of this number any more.
        fn look(pid: libc::pid_t) -> io::Result<Option<One>> {
            use std::os::unix::fs::MetadataExt;
            let gone = |err: &io::Error| err.kind() == io::ErrorKind::NotFound || err.raw_os_error() == Some(libc::ESRCH);
            let folder = format!("/proc/{pid}");
            let stat = match std::fs::read_to_string(format!("{folder}/stat")) {
                Ok(stat) => stat,
                Err(err) if gone(&err) => return Ok(None),
                Err(err) => return Err(err),
            };
            // The name, in brackets, may itself have brackets and spaces. After it: the state, the parent, the group.
            let one = || {
                let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
                let ended = matches!(fields.next()?, "Z" | "X");
                let (parent, group) = (fields.next()?.parse().ok()?, fields.next()?.parse().ok()?);
                Some(One { pid, group, owner: std::fs::metadata(&folder).ok().map(|data| data.uid()), parent, ended })
            };
            one().map(Some).ok_or_else(|| io::Error::other(format!("{folder}/stat is not as expected")))
        }

        fn all() -> io::Result<Vec<One>> {
            let mut all = Vec::new();
            for entry in std::fs::read_dir("/proc")? {
                if let Some(pid) = entry?.file_name().to_str().and_then(|name| name.parse().ok()) {
                    all.extend(look(pid)?);
                }
            }
            Ok(all)
        }

        fn me() -> libc::pid_t {
            // SAFETY: no arguments, cannot fail.
            unsafe { libc::getpid() }
        }

        /// This process's own children that run: none can change its number before it is waited for here.
        pub(super) fn children() -> io::Result<Vec<One>> {
            Ok(all()?.into_iter().filter(|one| one.parent == me() && !one.ended).collect())
        }

        /// Everything below this process that runs.
        pub(super) fn below() -> io::Result<Vec<One>> {
            let (mut rest, mut found, mut at) = (all()?, Vec::new(), vec![me()]);
            while let Some(parent) = at.pop() {
                let (mine, others): (Vec<_>, Vec<_>) = rest.into_iter().partition(|one| one.parent == parent);
                rest = others;
                at.extend(mine.iter().map(|one| one.pid));
                found.extend(mine.into_iter().filter(|one| !one.ended));
            }
            Ok(found)
        }

        /// Waits for each child that has ended; whether no child is left at all.
        pub(super) fn wait_for_ended() -> io::Result<bool> {
            loop {
                // SAFETY: no status is asked for.
                match unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) } {
                    0 => return Ok(false),
                    pid if pid > 0 => {}
                    _ => match io::Error::last_os_error() {
                        err if err.raw_os_error() == Some(libc::ECHILD) => return Ok(true),
                        err if err.kind() == io::ErrorKind::Interrupted => {}
                        err => return Err(err),
                    },
                }
            }
        }
    }

    #[cfg(any(test, not(target_os = "linux")))]
    pub(super) fn members_of(
        pids: Vec<libc::pid_t>,
        group: libc::pid_t,
        mut lookup: impl FnMut(libc::pid_t) -> io::Result<libc::pid_t>,
    ) -> io::Result<Vec<libc::pid_t>> {
        let mut members = Vec::new();
        for pid in pids.into_iter().filter(|pid| *pid > 0) {
            match lookup(pid) {
                Ok(found) if found == group => members.push(pid),
                Ok(_) => {}
                Err(err) if err.raw_os_error() == Some(libc::ESRCH) => {}
                Err(err) => return Err(err),
            }
        }
        Ok(members)
    }

    #[cfg(not(target_os = "linux"))]
    mod macos {
        use super::*;

        /// The processes of `group` that run, with their accounts where these can be read.
        pub(super) fn members(group: libc::pid_t) -> io::Result<Vec<(libc::pid_t, Option<libc::uid_t>)>> {
            let mut all: Vec<libc::pid_t> = vec![0; 4096];
            loop {
                // SAFETY: the buffer has the length given, in bytes; the answer is the count of numbers in it.
                let count = unsafe { libc::proc_listallpids(all.as_mut_ptr().cast(), (all.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int) };
                let count = usize::try_from(count).ok().filter(|count| *count > 0).ok_or_else(io::Error::last_os_error)?;
                if count < all.len() {
                    all.truncate(count);
                    break;
                }
                all.resize(all.len() * 2, 0);
            }
            let all = members_of(all, group, |pid| {
                // SAFETY: getpgid takes a process number and returns -1 on error.
                let value = unsafe { libc::getpgid(pid) };
                if value < 0 { Err(io::Error::last_os_error()) } else { Ok(value) }
            })?;
            Ok(all.into_iter().filter_map(running).collect())
        }

        /// None when it has ended.
        fn running(pid: libc::pid_t) -> Option<(libc::pid_t, Option<libc::uid_t>)> {
            let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
            let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
            // SAFETY: at most `size` bytes are written into `info`, which is read only when all of them were.
            unsafe {
                if libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, info.as_mut_ptr().cast(), size) != size {
                    // Another account's may not be read; it runs all the same.
                    return (io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)).then_some((pid, None));
                }
                let info = info.assume_init();
                (info.pbi_status != libc::SZOMB).then_some((pid, Some(info.pbi_uid)))
            }
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::os::windows::process::CommandExt;
    use std::process::Child;

    use ragon_supervisor::windows_job::{ENGINE_CREATION_FLAGS, Job};

    use super::*;

    /// The program and what it started, in a Job Object whose only handle is the runner's: when the
    /// runner is gone, however it ended, Windows ends what is in it.
    pub(super) struct Inside {
        program: Child,
        object: Job,
    }

    impl Inside {
        /// The program is made suspended and goes on when it is in the Job Object.
        pub(super) fn start(mut program: Command, _runner: &File) -> io::Result<Self> {
            let object = Job::new()?;
            let mut program = program.creation_flags(ENGINE_CREATION_FLAGS).stdin(Stdio::null()).spawn()?;
            if let Err(err) = object.adopt_suspended(&program) {
                let _ = program.kill();
                let _ = program.wait();
                return Err(err);
            }
            Ok(Self { program, object })
        }
    }

    impl Boundary for Inside {
        const EMPTY: Outcome = Outcome::Ended;

        fn signal(&mut self, hard: bool) -> io::Result<bool> {
            if hard { self.object.terminate(1).map(|()| true) } else { Ok(false) }
        }

        fn ended(&mut self) -> Option<i32> {
            Some(self.program.try_wait().ok()??.code().unwrap_or(1))
        }

        fn left(&mut self) -> io::Result<Vec<String>> {
            Ok(match self.object.active_processes()? {
                0 => Vec::new(),
                1 => vec!["1 process".into()],
                count => vec![format!("{count} processes")],
            })
        }
    }
}

#[cfg(test)]
mod tests;
