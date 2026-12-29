//! The Job Object the engine runs in. It is created with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` and
//! only the supervisor holds its handle, so when the supervisor dies, however it dies, Windows
//! closes the handle and kills the engine and everything the engine started. The engine is created
//! suspended and resumed only after it is in the job, so nothing it starts can escape the job.

use std::io;
use std::os::windows::io::AsRawHandle;
use std::process::Child;

use windows_sys::Win32::Foundation::{CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS, TH32CS_SNAPTHREAD, THREADENTRY32,
    Thread32First, Thread32Next,
};
use windows_sys::Win32::System::IO::{CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_CPU_RATE_CONTROL_ENABLE,
    JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP, JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_JOB_MEMORY,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_ASSOCIATE_COMPLETION_PORT, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_CPU_RATE_CONTROL_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectAssociateCompletionPortInformation, JobObjectBasicAccountingInformation,
    JobObjectCpuRateControlInformation, JobObjectExtendedLimitInformation, QueryInformationJobObject,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetCurrentProcess, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
};

/// `CREATE_SUSPENDED | CREATE_NO_WINDOW`, the creation flags of the engine.
pub const ENGINE_CREATION_FLAGS: u32 =
    windows_sys::Win32::System::Threading::CREATE_SUSPENDED | windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

pub struct Job(HANDLE);

// The handle is a kernel object handle, usable from any thread.
unsafe impl Send for Job {}

/// `JOB_OBJECT_MSG_PROCESS_MEMORY_LIMIT` and `JOB_OBJECT_MSG_JOB_MEMORY_LIMIT`: what the job's
/// completion port receives when an allocation is refused at the cap.
const MSG_PROCESS_MEMORY_LIMIT: u32 = 9;
const MSG_JOB_MEMORY_LIMIT: u32 = 10;

/// The limits of a node job's Job Object (src/job_runner.rs). Windows refuses the allocation
/// that would pass `memory_bytes` (it kills nothing); the completion port reports it and the
/// runner stops the job. Time is the runner's own wall clock, not `JOB_OBJECT_LIMIT_JOB_TIME`
/// (CPU time).
#[derive(Clone, Copy, Debug)]
pub struct JobLimits {
    pub memory_bytes: u64,
    pub max_processes: u32,
}

/// Puts this process in a Job Object of its own for the rest of its life: when it ends, however it
/// ends, everything it started ends too.
///
/// # Errors
/// Windows made no job, or would not take this process into it.
pub fn end_all_with_this_process() -> io::Result<()> {
    let job = Job::new()?;
    // SAFETY: a valid job handle and the pseudo-handle of this process.
    if unsafe { AssignProcessToJobObject(job.0, GetCurrentProcess()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // Closing the handle is what kills: only the end of this process may.
    std::mem::forget(job);
    Ok(())
}

/// `percent` of one processor as Windows counts it: hundredths of a percent of all of them. None when
/// that is the whole machine.
fn cpu_rate(percent: u32, processors: u32) -> Option<u32> {
    (processors.saturating_mul(100) > percent).then(|| (percent.saturating_mul(100) / processors).max(1))
}

/// A Job Object with limits and a completion port that reports the memory cap.
pub struct LimitedJob {
    job: Job,
    port: HANDLE,
    tripped: bool,
}

unsafe impl Send for LimitedJob {}

impl LimitedJob {
    pub fn new(limits: JobLimits) -> io::Result<Self> {
        let job = Job::new()?;
        // SAFETY: plain Win32 calls on handles owned here; the port is closed in Drop.
        unsafe {
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags =
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            info.BasicLimitInformation.ActiveProcessLimit = limits.max_processes;
            info.JobMemoryLimit = limits.memory_bytes as usize;
            let ok = SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            let port = CreateIoCompletionPort(INVALID_HANDLE_VALUE, 0, 0, 1);
            if port == 0 {
                return Err(io::Error::last_os_error());
            }
            let limited = LimitedJob { job, port, tripped: false };
            let assoc = JOBOBJECT_ASSOCIATE_COMPLETION_PORT { CompletionKey: std::ptr::null_mut(), CompletionPort: port };
            let ok = SetInformationJobObject(
                limited.job.0,
                JobObjectAssociateCompletionPortInformation,
                (&assoc as *const JOBOBJECT_ASSOCIATE_COMPLETION_PORT).cast(),
                std::mem::size_of::<JOBOBJECT_ASSOCIATE_COMPLETION_PORT>() as u32,
            );
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(limited)
        }
    }

    /// Holds everything in the job to `percent` of one processor (400 is four of them). A machine with
    /// no more than that has nothing to hold.
    pub fn cap_cpu(&self, percent: u32) -> io::Result<()> {
        // SAFETY: no preconditions.
        let processors = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
        let Some(rate) = cpu_rate(percent, processors) else { return Ok(()) };
        // SAFETY: valid job handle; plain data with the flags that make `CpuRate` the union's member.
        let ok = unsafe {
            let mut info: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION = std::mem::zeroed();
            info.ControlFlags = JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;
            info.Anonymous.CpuRate = rate;
            SetInformationJobObject(
                self.job.0,
                JobObjectCpuRateControlInformation,
                (&info as *const JOBOBJECT_CPU_RATE_CONTROL_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>() as u32,
            )
        };
        if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }

    pub fn adopt_suspended(&self, child: &Child) -> io::Result<()> {
        self.job.adopt_suspended(child)
    }

    pub fn terminate(&self, exit_code: u32) -> io::Result<()> {
        self.job.terminate(exit_code)
    }

    /// True once an allocation in the job was refused at the cap (drains the port's messages).
    pub fn memory_tripped(&mut self) -> bool {
        loop {
            let mut message = 0u32;
            let mut key = 0usize;
            let mut overlapped: *mut OVERLAPPED = std::ptr::null_mut();
            // SAFETY: valid port handle and out pointers; zero timeout.
            let ok = unsafe { GetQueuedCompletionStatus(self.port, &mut message, &mut key, &mut overlapped, 0) };
            if ok == 0 {
                break;
            }
            if message == MSG_JOB_MEMORY_LIMIT || message == MSG_PROCESS_MEMORY_LIMIT {
                self.tripped = true;
            }
        }
        self.tripped
    }

    /// The job's peak committed memory, in bytes.
    pub fn peak_memory(&self) -> Option<u64> {
        // SAFETY: valid job handle; the struct is plain data.
        unsafe {
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            let ok = QueryInformationJobObject(
                self.job.0,
                JobObjectExtendedLimitInformation,
                (&mut info as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                std::ptr::null_mut(),
            );
            (ok != 0).then_some(info.PeakJobMemoryUsed as u64)
        }
    }
}

impl Drop for LimitedJob {
    fn drop(&mut self) {
        // SAFETY: we own the port handle; the job closes itself.
        unsafe { CloseHandle(self.port) };
    }
}

#[cfg(test)]
pub(crate) mod fixture {
    std::thread_local! {
        pub(crate) static REFUSE_CREATION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
}

impl Job {
    pub fn new() -> io::Result<Self> {
        #[cfg(test)]
        if fixture::REFUSE_CREATION.get() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        // SAFETY: plain Win32 calls; the handle is owned by the returned value and closed in Drop.
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle == 0 {
                return Err(io::Error::last_os_error());
            }
            let job = Job(handle);
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }
    }

    /// Puts a child spawned with [`ENGINE_CREATION_FLAGS`] in the job, then resumes its threads.
    pub fn adopt_suspended(&self, child: &Child) -> io::Result<()> {
        // SAFETY: the child's handle is valid while `child` lives.
        let ok = unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle() as HANDLE) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        resume_threads(child.id())
    }

    /// Kills every process in the job (the job itself stays usable for the next engine).
    pub fn terminate(&self, exit_code: u32) -> io::Result<()> {
        // SAFETY: valid job handle.
        if unsafe { TerminateJobObject(self.0, exit_code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// A second handle to the same job, for the memory watchdog's thread (src/host_watch.rs). The
    /// job dies when the last handle closes, and both are the supervisor's.
    pub fn duplicate(&self) -> io::Result<Job> {
        let mut copy: HANDLE = 0;
        // SAFETY: valid job handle; the copy is owned by the returned Job and closed on drop.
        let ok = unsafe {
            let me = GetCurrentProcess();
            DuplicateHandle(me, self.0, me, &mut copy, 0, 0, DUPLICATE_SAME_ACCESS)
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Job(copy))
    }

    /// How many processes run in the job.
    pub fn active_processes(&self) -> io::Result<u32> {
        // SAFETY: valid job handle and a buffer of the size passed.
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            QueryInformationJobObject(
                self.0,
                JobObjectBasicAccountingInformation,
                &mut info as *mut _ as *mut _,
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info.ActiveProcesses)
    }
}

impl crate::host_watch::Kill for Job {
    /// An unreadable job counts as running: the watchdog may then kill an empty job, which is harmless.
    fn active(&self) -> bool {
        self.active_processes().map_or(true, |n| n > 0)
    }

    fn kill(&self, exit_code: u32) -> io::Result<()> {
        self.terminate(exit_code)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: we own the handle. Closing it kills what is left in the job.
        unsafe { CloseHandle(self.0) };
    }
}

/// The number of the process that started `pid`. That one may have ended, and its number may be another
/// process's by now: whoever relies on it compares when the two were created.
pub(crate) fn parent(pid: u32) -> io::Result<u32> {
    // SAFETY: the snapshot is closed before returning, and the entry carries its size.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = None;
        let mut more = Process32FirstW(snap, &mut entry) != 0;
        while more && found.is_none() {
            found = (entry.th32ProcessID == pid).then_some(entry.th32ParentProcessID);
            more = Process32NextW(snap, &mut entry) != 0;
        }
        CloseHandle(snap);
        found.ok_or_else(|| io::ErrorKind::NotFound.into())
    }
}

/// Resumes every thread of `pid` (a process created suspended has exactly one).
pub(crate) fn resume_threads(pid: u32) -> io::Result<()> {
    // SAFETY: snapshot and thread handles are closed before returning.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut resumed = 0;
        let mut more = Thread32First(snap, &mut entry) != 0;
        while more {
            if entry.th32OwnerProcessID == pid {
                let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                if thread != 0 {
                    if ResumeThread(thread) != u32::MAX {
                        resumed += 1;
                    }
                    CloseHandle(thread);
                }
            }
            more = Thread32Next(snap, &mut entry) != 0;
        }
        CloseHandle(snap);
        if resumed == 0 {
            return Err(io::Error::other(format!("could not resume any thread of pid {pid}")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    #[test]
    fn a_cpu_share_is_of_the_whole_machine() {
        assert_eq!(cpu_rate(400, 32), Some(1250));
        assert_eq!(cpu_rate(400, 8), Some(5000));
        assert_eq!(cpu_rate(400, 4), None);
        assert_eq!(cpu_rate(400, 2), None);
    }

    /// One endless loop of `cmd` takes a whole processor when nothing holds it.
    #[test]
    fn a_job_gets_no_more_processor_time_than_its_cap() {
        let mut job = LimitedJob::new(JobLimits { memory_bytes: 1 << 30, max_processes: 64 }).unwrap();
        job.cap_cpu(50).unwrap();
        let began = std::time::Instant::now();
        let mut child = Command::new("cmd")
            .args(["/d", "/c", "for /L %i in (0,0,1) do @rem"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .creation_flags(ENGINE_CREATION_FLAGS)
            .spawn()
            .unwrap();
        job.adopt_suspended(&child).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(6));
        let (used, wall) = (cpu_seconds(&child), began.elapsed().as_secs_f64());
        job.terminate(1).unwrap();
        let _ = child.wait();
        assert!(used > 0.5, "the loop did not run: {used} s");
        assert!(used < wall * 0.75, "{used} s of processor time in {wall} s under a cap of half a processor");
    }

    fn cpu_seconds(child: &Child) -> f64 {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::GetProcessTimes;
        let none = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut created, mut ended, mut kernel, mut user) = (none, none, none, none);
        // SAFETY: the child's own handle and four out parameters.
        assert_ne!(unsafe { GetProcessTimes(child.as_raw_handle() as HANDLE, &mut created, &mut ended, &mut kernel, &mut user) }, 0);
        let ticks = |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
        (ticks(kernel) + ticks(user)) as f64 / 1e7
    }
}
