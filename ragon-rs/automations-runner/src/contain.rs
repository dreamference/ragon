//! What holds a run's processes where systemd does not (§4.4 step 3, §4.9).
//!
//! A Mac has no cgroup. As for its node jobs (DREAMFERENCE_MAC_NODE.md §4.5), the app-server leads a
//! process group, and a thread samples once a second the memory of the group, of every descendant
//! and of every process an earlier sample saw, and kills them all over the limits. A process that
//! was seen once stays known by its pid and start time, so one that leaves the group and its parent
//! is still counted and killed; one that does both between two samples is not. A guard process kills
//! the group when the runner itself dies (`ragon_supervisor::macos_guard`).
//!
//! There is no CPU quota on a Mac: the run gets a lower priority instead.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Child;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ragon_supervisor::footprint::{Footprint, SIGKILL, SystemFootprint, signal_job};

/// How often the processes are measured.
const SAMPLE: Duration = Duration::from_secs(1);

/// What a run may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    pub memory_bytes: u64,
    pub processes: usize,
    /// How long the processes may exist, whatever the runner does (`RuntimeMaxSec` on Linux).
    pub lifetime: Duration,
}

/// The processes of one run, known by pid and start time.
struct Tree {
    leader: i32,
    seen: BTreeMap<i32, u64>,
}

impl Tree {
    /// The processes that run now: the group, the descendants of the leader and of those seen before.
    fn now(&mut self, system: &dyn Footprint) -> BTreeSet<i32> {
        self.seen.retain(|pid, started| system.started(*pid) == Some(*started));
        let mut pids = system.pids(self.leader, self.leader);
        for pid in self.seen.keys() {
            // One that left the run's group (`setsid`) leads a group of its own.
            pids.extend(system.pids(*pid, *pid));
        }
        for pid in &pids {
            if let Some(started) = system.started(*pid) {
                self.seen.entry(*pid).or_insert(started);
            }
        }
        pids
    }

    fn kill(&mut self, system: &dyn Footprint) {
        // Again while there are some: one may start another between the sample and the signal.
        for _ in 0..5 {
            let pids = self.now(system);
            if pids.is_empty() {
                return;
            }
            signal_job(self.leader, &pids, SIGKILL);
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Why the limits end a run that uses this much, if they do.
fn over(caps: &Caps, processes: usize, bytes: u64, age: Duration) -> Option<String> {
    if bytes > caps.memory_bytes {
        Some(format!("memory limit reached ({} MiB)", caps.memory_bytes >> 20))
    } else if processes > caps.processes {
        Some(format!("process limit reached ({})", caps.processes))
    } else if age > caps.lifetime {
        Some("time limit reached".to_owned())
    } else {
        None
    }
}

/// The limits on one started app-server. [`Contained::end`] (or a drop) kills what is left of it.
pub struct Contained {
    tree: Arc<Mutex<Tree>>,
    ended: Arc<Mutex<Option<String>>>,
    stop: Option<Sender<()>>,
    watcher: Option<JoinHandle<()>>,
    #[cfg(target_os = "macos")]
    guard: i32,
}

impl Contained {
    /// Holds `child`, which must have been started as the leader of its own process group.
    pub fn hold(child: &Child, caps: Caps) -> std::io::Result<Contained> {
        let leader = i32::try_from(child.id()).map_err(std::io::Error::other)?;
        #[cfg(target_os = "macos")]
        let guard = ragon_supervisor::macos_guard::spawn(child.id())?;
        let tree = Arc::new(Mutex::new(Tree { leader, seen: BTreeMap::new() }));
        let ended = Arc::new(Mutex::new(None));
        let (stop, stopped) = mpsc::channel();
        let (held, why) = (tree.clone(), ended.clone());
        let started = Instant::now();
        let watcher = std::thread::spawn(move || {
            loop {
                {
                    let mut tree = held.lock().unwrap_or_else(PoisonError::into_inner);
                    let pids = tree.now(&SystemFootprint);
                    let bytes = pids.iter().map(|pid| SystemFootprint.bytes(*pid)).sum();
                    if let Some(reason) = over(&caps, pids.len(), bytes, started.elapsed()) {
                        // Before the kill: the reader sees the app-server's end at once.
                        *why.lock().unwrap_or_else(PoisonError::into_inner) = Some(reason);
                        tree.kill(&SystemFootprint);
                        return;
                    }
                }
                if stopped.recv_timeout(SAMPLE) != Err(RecvTimeoutError::Timeout) {
                    return;
                }
            }
        });
        Ok(Contained {
            tree,
            ended,
            stop: Some(stop),
            watcher: Some(watcher),
            #[cfg(target_os = "macos")]
            guard,
        })
    }

    /// The limit that ended the run, if one did.
    pub fn reason(&self) -> Option<String> {
        self.ended.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Ends the watch and kills every process of the run. The caller reaps its child afterwards.
    pub fn end(&mut self) {
        let Some(stop) = self.stop.take() else { return };
        drop(stop);
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }
        self.tree.lock().unwrap_or_else(PoisonError::into_inner).kill(&SystemFootprint);
        #[cfg(target_os = "macos")]
        ragon_supervisor::macos_guard::reap(self.guard, Duration::from_secs(1));
    }
}

impl Drop for Contained {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPS: Caps = Caps { memory_bytes: 100 << 20, processes: 3, lifetime: Duration::from_secs(60) };

    #[test]
    fn each_limit_has_its_own_reason_and_none_is_reached_at_the_limit() {
        let age = Duration::from_secs(60);
        assert_eq!(over(&CAPS, 3, 100 << 20, age), None);
        assert_eq!(over(&CAPS, 3, (100 << 20) + 1, age).unwrap(), "memory limit reached (100 MiB)");
        assert_eq!(over(&CAPS, 4, 0, age).unwrap(), "process limit reached (3)");
        assert_eq!(over(&CAPS, 1, 0, age + SAMPLE).unwrap(), "time limit reached");
    }

    /// Pid 5 was the run's; it has ended and the system gave its number to another program.
    #[test]
    fn a_pid_that_belongs_to_another_program_now_is_forgotten() {
        struct Reused;
        impl Footprint for Reused {
            fn pids(&self, _: i32, leader: i32) -> BTreeSet<i32> {
                if leader == 5 { [5].into() } else { BTreeSet::new() }
            }
            fn bytes(&self, _: i32) -> u64 {
                0
            }
            fn started(&self, _: i32) -> Option<u64> {
                Some(900)
            }
        }
        let mut tree = Tree { leader: 4, seen: [(5, 100)].into() };
        assert!(tree.now(&Reused).is_empty());
        let mut same = Tree { leader: 4, seen: [(5, 900)].into() };
        assert_eq!(same.now(&Reused), [5].into());
    }
}
