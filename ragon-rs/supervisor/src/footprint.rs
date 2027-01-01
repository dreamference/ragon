//! A job's processes and their memory, for the Unix job runner (src/job_runner.rs;
//! specs/DREAMFERENCE_MAC_NODE.md §4.5). macOS ignores `RLIMIT_AS` and `RLIMIT_RSS`, so the
//! supervisor samples the physical footprint (`proc_pid_rusage`, `ri_phys_footprint`: what
//! Activity Monitor calls Memory, which counts compressed and swapped pages too) of every process
//! in the job's group and below its leader, and kills the group over the cap. On Linux, where the
//! tests also run, the sample is the resident set (`VmRSS`) of the same processes.
//!
//! Hand-written declarations of the few C functions used, so the crate needs no `libc`.

use std::collections::BTreeSet;

pub const SIGTERM: i32 = 15;
pub const SIGKILL: i32 = 9;

unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
    fn waitid(kind: i32, id: u32, info: *mut std::ffi::c_void, options: i32) -> i32;
}

/// Whether the child `pid` of this process ended, without reaping it: until it is reaped, its number, which
/// is also that of the group it leads, is given to nobody else, so the group can still be signalled.
///
/// # Errors
/// It is no child of this process, or it was reaped. A wait that a signal interrupts is asked again.
pub fn has_ended(pid: i32) -> std::io::Result<bool> {
    loop {
        match asked_whether_ended(pid) {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            answer => return answer,
        }
    }
}

/// Whether the number of `pid`, a child that is not reaped here yet, is another process's by now: somebody
/// else reaped the child, and the number was given away. Nothing may be signalled by it then.
pub fn given_away(pid: i32) -> bool {
    const ECHILD: i32 = 10;
    has_ended(pid).is_err_and(|error| error.raw_os_error() == Some(ECHILD)) && SystemFootprint.started(pid).is_some()
}

fn asked_whether_ended(pid: i32) -> std::io::Result<bool> {
    const P_PID: i32 = 1;
    const WNOHANG: i32 = 1;
    const WEXITED: i32 = 4;
    const WNOWAIT: i32 = if cfg!(target_os = "macos") { 0x20 } else { 0x0100_0000 };
    // Larger than any `siginfo_t`, zeroed; its first field, the signal, stays 0 while the child runs.
    let mut info = [0u64; 32];
    #[cfg(test)]
    if let Some(error) = fixture::WAIT_ERROR.with_borrow_mut(|next| next.as_mut().and_then(|next| next())) {
        return Err(std::io::Error::from_raw_os_error(error));
    }
    // SAFETY: the buffer outsizes siginfo_t and is aligned for it.
    let rc = unsafe { waitid(P_PID, pid as u32, info.as_mut_ptr().cast(), WEXITED | WNOHANG | WNOWAIT) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the buffer begins with the signal, an i32.
    Ok(unsafe { info.as_ptr().cast::<i32>().read() } != 0)
}

/// Sends `sig` to the process group `pgid` and to every process in `pids` (a child that left the
/// group with `setpgid` is still caught by its parentage).
pub fn signal_job(pgid: i32, pids: &BTreeSet<i32>, sig: i32) {
    #[cfg(test)]
    if pgid > 1 && SystemFootprint.started(pgid).is_none() {
        fixture::FREED.with_borrow_mut(|freed| freed.push(pgid));
    }
    signal_job_with(pgid, pids, sig, |pid, sig| {
        // SAFETY: plain system call; a negative pid addresses the group.
        unsafe { kill(pid, sig) };
    });
}

#[cfg(test)]
pub mod fixture {
    pub type WaitError = Box<dyn FnMut() -> Option<i32>>;

    thread_local! {
        /// The groups this thread signalled after their leader was reaped: the number can be another's by then.
        pub static FREED: std::cell::RefCell<Vec<i32>> = const { std::cell::RefCell::new(Vec::new()) };
        /// Asked at each wait of this thread: the error that the system answers with, None for its own answer.
        pub static WAIT_ERROR: std::cell::RefCell<Option<WaitError>> = const { std::cell::RefCell::new(None) };
    }
}

/// [`signal_job`] through `send(target, sig)`; a negative target is a group. Pids 0 and 1 (and a
/// group of them) are never targeted. The tests substitute a recording `send`.
pub fn signal_job_with(pgid: i32, pids: &BTreeSet<i32>, sig: i32, mut send: impl FnMut(i32, i32)) {
    if pgid > 1 {
        send(-pgid, sig);
    }
    for &pid in pids {
        if pid > 1 {
            send(pid, sig);
        }
    }
}

/// How the runner measures a job; the tests substitute their own.
pub trait Footprint: Send + Sync {
    /// The job's processes: the members of group `pgid` and every descendant of `leader`.
    fn pids(&self, pgid: i32, leader: i32) -> BTreeSet<i32>;
    /// The memory of one process in bytes, 0 when it is gone.
    fn bytes(&self, pid: i32) -> u64;
    /// When the process started, in the platform's own unit: with the pid it names one process, so a
    /// pid that was given to another one is told apart. None when it is gone or cannot be told.
    fn started(&self, _pid: i32) -> Option<u64> {
        None
    }
    /// The sum over [`Footprint::pids`].
    fn total(&self, pgid: i32, leader: i32) -> u64 {
        self.pids(pgid, leader).into_iter().map(|p| self.bytes(p)).sum()
    }
}

/// The real measurement of this platform.
pub struct SystemFootprint;

fn descendants(roots: &BTreeSet<i32>, mut children_of: impl FnMut(i32) -> Vec<i32>) -> BTreeSet<i32> {
    let mut all = roots.clone();
    let mut queue: Vec<i32> = roots.iter().copied().collect();
    while let Some(pid) = queue.pop() {
        for child in children_of(pid) {
            if all.insert(child) {
                queue.push(child);
            }
        }
    }
    all
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;

    const PROC_PGRP_ONLY: u32 = 2;
    const PROC_PPID_ONLY: u32 = 6;
    const RUSAGE_INFO_V0: i32 = 0;
    /// `ri_phys_footprint`'s index in `rusage_info_v0` read as `u64`s: 16 bytes of uuid, then
    /// user time, system time, idle wake-ups, interrupt wake-ups, page-ins, wired, resident.
    const PHYS_FOOTPRINT_INDEX: usize = 9;
    /// `ri_proc_start_abstime`, the field after it.
    const START_INDEX: usize = 10;

    unsafe extern "C" {
        fn proc_listpids(kind: u32, typeinfo: u32, buffer: *mut c_void, buffersize: i32) -> i32;
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut c_void) -> i32;
    }

    pub fn list(kind_is_pgrp: bool, id: i32) -> Vec<i32> {
        let kind = if kind_is_pgrp { PROC_PGRP_ONLY } else { PROC_PPID_ONLY };
        let mut buf = vec![0i32; 4096];
        // SAFETY: the buffer is valid for its stated size in bytes.
        let bytes = unsafe {
            proc_listpids(kind, id as u32, buf.as_mut_ptr().cast(), (buf.len() * 4) as i32)
        };
        if bytes <= 0 {
            return Vec::new();
        }
        buf.truncate((bytes as usize / 4).min(buf.len()));
        buf.retain(|&p| p > 0);
        buf
    }

    fn usage(pid: i32) -> Option<[u64; 64]> {
        // Larger than any rusage_info version, zeroed.
        let mut info = [0u64; 64];
        // SAFETY: the buffer outsizes rusage_info_v0.
        let rc = unsafe { proc_pid_rusage(pid, RUSAGE_INFO_V0, info.as_mut_ptr().cast()) };
        (rc == 0).then_some(info)
    }

    pub fn footprint(pid: i32) -> u64 {
        usage(pid).map_or(0, |info| info[PHYS_FOOTPRINT_INDEX])
    }

    pub fn started(pid: i32) -> Option<u64> {
        usage(pid).map(|info| info[START_INDEX])
    }
}

#[cfg(target_os = "macos")]
impl Footprint for SystemFootprint {
    fn pids(&self, pgid: i32, leader: i32) -> BTreeSet<i32> {
        let mut roots: BTreeSet<i32> = mac::list(true, pgid).into_iter().collect();
        if leader > 0 {
            roots.insert(leader);
        }
        descendants(&roots, |pid| mac::list(false, pid))
    }
    fn bytes(&self, pid: i32) -> u64 {
        mac::footprint(pid)
    }
    fn started(&self, pid: i32) -> Option<u64> {
        mac::started(pid)
    }
}

#[cfg(not(target_os = "macos"))]
mod procfs {
    /// (pid, ppid, pgrp) of every process, from /proc/<pid>/stat.
    pub fn table() -> Vec<(i32, i32, i32)> {
        let Ok(dir) = std::fs::read_dir("/proc") else { return Vec::new() };
        dir.filter_map(|e| {
            let pid: i32 = e.ok()?.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            // The command name is in parentheses and may contain spaces.
            let rest = &stat[stat.rfind(')')? + 2..];
            let mut f = rest.split(' ');
            let _state = f.next()?;
            let ppid = f.next()?.parse().ok()?;
            let pgrp = f.next()?.parse().ok()?;
            Some((pid, ppid, pgrp))
        })
        .collect()
    }

    /// Field 22 of /proc/<pid>/stat: clock ticks from boot to the process's start.
    pub fn started(pid: i32) -> Option<u64> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // The first field after the name is the third.
        stat[stat.rfind(')')? + 2..].split(' ').nth(19)?.parse().ok()
    }

    pub fn rss(pid: i32) -> u64 {
        let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else { return 0 };
        status
            .lines()
            .find_map(|l| l.strip_prefix("VmRSS:"))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
            .map_or(0, |kb| kb * 1024)
    }
}

#[cfg(not(target_os = "macos"))]
impl Footprint for SystemFootprint {
    fn pids(&self, pgid: i32, leader: i32) -> BTreeSet<i32> {
        let table = procfs::table();
        let mut roots: BTreeSet<i32> = table.iter().filter(|t| t.2 == pgid).map(|t| t.0).collect();
        if leader > 0 && table.iter().any(|t| t.0 == leader) {
            roots.insert(leader);
        }
        descendants(&roots, |pid| table.iter().filter(|t| t.1 == pid).map(|t| t.0).collect())
    }
    fn bytes(&self, pid: i32) -> u64 {
        procfs::rss(pid)
    }
    fn started(&self, pid: i32) -> Option<u64> {
        procfs::started(pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descendants_follow_parentage_once() {
        let tree = |p: i32| match p {
            10 => vec![11, 12],
            11 => vec![13],
            13 => vec![10], // a cycle must not loop
            _ => vec![],
        };
        let roots: BTreeSet<i32> = [10].into_iter().collect();
        assert_eq!(descendants(&roots, tree).into_iter().collect::<Vec<_>>(), vec![10, 11, 12, 13]);
    }

    #[test]
    fn this_process_is_measured() {
        let me = std::process::id() as i32;
        assert!(SystemFootprint.bytes(me) > 0);
        assert!(SystemFootprint.pids(0, me).contains(&me));
    }

    #[test]
    fn a_process_keeps_its_start_and_a_later_one_has_another() {
        let me = std::process::id() as i32;
        let mine = SystemFootprint.started(me).expect("this process runs");
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(SystemFootprint.started(me), Some(mine));
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let theirs = SystemFootprint.started(child.id() as i32);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(theirs.expect("the child ran") > mine);
        assert_eq!(SystemFootprint.started(child.id() as i32), None);
    }

    #[test]
    fn total_sums_the_bytes_of_every_pid_listed() {
        struct Fake;
        impl Footprint for Fake {
            fn pids(&self, pgid: i32, leader: i32) -> BTreeSet<i32> {
                assert_eq!((pgid, leader), (7, 8));
                [8, 9, 10].into_iter().collect()
            }
            fn bytes(&self, pid: i32) -> u64 {
                u64::from(pid.unsigned_abs()) * 100
            }
        }
        assert_eq!(Fake.total(7, 8), 2700);
        struct Empty;
        impl Footprint for Empty {
            fn pids(&self, _: i32, _: i32) -> BTreeSet<i32> {
                BTreeSet::new()
            }
            fn bytes(&self, _: i32) -> u64 {
                panic!("no pid, no measurement")
            }
        }
        assert_eq!(Empty.total(1, 1), 0);
    }

    #[test]
    fn descendants_of_no_roots_is_empty_and_a_leaf_keeps_only_itself() {
        let none: BTreeSet<i32> = BTreeSet::new();
        assert!(descendants(&none, |_| vec![99]).is_empty());
        let roots: BTreeSet<i32> = [5].into_iter().collect();
        assert_eq!(descendants(&roots, |_| vec![]), roots);
    }
}
