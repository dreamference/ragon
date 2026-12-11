//! The Ragon WSL2 distribution under the supervisor (specs/DREAMFERENCE_RAGON_NODE_SIDECARS.md
//! W4, W5, C4). Like `core` it does no I/O of its own: the distribution (`wsl.exe` in production)
//! and the host's memory come in as traits and the clock as an argument, so the lifecycle and the
//! memory rule are tested on Linux with stand-ins.
//!
//! * W4: started at boot with the node, stopped with the node; a failed start is retried with
//!   backoff and never touches the engine (C4: the node stays ready).
//! * W5: the distribution's memory sits outside the engine's Job Object. When the host's
//!   available memory falls under the reserve, or the distribution's committed memory passes its
//!   cap, the distribution is stopped first. The engine is only asked to stop when the
//!   distribution is already down and memory is still short ([`Verdict::StopEngine`]): the least
//!   important first. A distribution stopped for memory comes back only when memory has
//!   recovered by a margin (no start/stop flapping).

use std::time::{Duration, Instant};

use crate::core::{Backoff, render_status};

/// The distribution as the supervisor sees it.
pub trait Distribution {
    /// Starts the distribution (`wsl.exe -d Ragon` with the sidecars' units running inside).
    fn start(&mut self) -> std::io::Result<()>;
    /// Stops it (`wsl.exe --terminate Ragon`).
    fn stop(&mut self) -> std::io::Result<()>;
    fn running(&mut self) -> std::io::Result<bool>;
    /// The VM's committed memory in bytes; `None` when it cannot be read.
    fn committed_bytes(&mut self) -> Option<u64>;
}

/// Host memory the rule reads.
pub trait HostMemory {
    /// Bytes available to new allocations; `None` when it cannot be read.
    fn available_bytes(&mut self) -> Option<u64>;
}

#[derive(Clone, Debug)]
pub struct MemoryPolicy {
    /// Available memory under this stops the distribution (and, if still short, asks for the engine).
    pub host_reserve_bytes: u64,
    /// The distribution's committed memory over this stops it (W2's cap; SG7 "past its cap").
    pub cap_bytes: u64,
    /// After a memory stop the distribution restarts only with available memory over
    /// `host_reserve_bytes + restart_margin_bytes`.
    pub restart_margin_bytes: u64,
}

impl MemoryPolicy {
    pub fn new(host_reserve_bytes: u64, cap_bytes: u64) -> Self {
        Self { host_reserve_bytes, cap_bytes, restart_margin_bytes: 2 << 30 }
    }
}

/// What the memory rule asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    StopDistribution(String),
    /// The distribution is already down and memory is still short.
    StopEngine(String),
}

/// The rule, pure. `distribution_running` is whether the distribution is up now. Unreadable
/// memory (`None`) is never a reason to stop anything: a broken reader must not take sidecars or
/// the engine down (the safer failure for the node).
pub fn memory_verdict(
    policy: &MemoryPolicy,
    available: Option<u64>,
    committed: Option<u64>,
    distribution_running: bool,
) -> Verdict {
    if distribution_running {
        if let Some(c) = committed.filter(|c| *c > policy.cap_bytes) {
            return Verdict::StopDistribution(format!("distribution memory {} MB is over its cap {} MB", mb(c), mb(policy.cap_bytes)));
        }
    }
    match available {
        Some(a) if a < policy.host_reserve_bytes => {
            let why = format!("host memory {} MB is under the reserve {} MB", mb(a), mb(policy.host_reserve_bytes));
            if distribution_running { Verdict::StopDistribution(why) } else { Verdict::StopEngine(why) }
        }
        _ => Verdict::Ok,
    }
}

fn mb(bytes: u64) -> u64 {
    bytes >> 20
}

/// The distribution's state, the `state:` of its status lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DState {
    Stopped,
    Stopping,
    Running,
    /// A start failed; the next try is at `next_start`.
    Waiting,
    /// Stopped by the memory rule; held until memory recovers.
    MemoryStopped,
}

impl DState {
    pub fn as_str(self) -> &'static str {
        match self {
            DState::Stopping => "stopping",
            DState::Stopped => "stopped",
            DState::Running => "running",
            DState::Waiting => "waiting",
            DState::MemoryStopped => "memory-stopped",
        }
    }
}

pub struct DistributionSupervisor<D: Distribution, M: HostMemory> {
    dist: D,
    mem: M,
    policy: MemoryPolicy,
    state: DState,
    backoff: Backoff,
    next_start: Option<Instant>,
    wanted: bool,
    running_since: Option<Instant>,
    reason: Option<String>,
    engine_stop_requested: bool,
    memory_stops: u64,
}

impl<D: Distribution, M: HostMemory> DistributionSupervisor<D, M> {
    /// Wanted from the start: the node's boot starts the distribution on the first tick (W4).
    pub fn new(dist: D, mem: M, policy: MemoryPolicy) -> Self {
        Self {
            dist,
            mem,
            policy,
            state: DState::Stopped,
            backoff: Backoff::new(Duration::from_secs(2), Duration::from_secs(60)),
            next_start: None,
            wanted: true,
            running_since: None,
            reason: None,
            engine_stop_requested: false,
            memory_stops: 0,
        }
    }

    pub fn state(&self) -> DState {
        self.state
    }

    /// True once after the rule found the distribution already down and memory still short: the
    /// caller then stops the engine (and the flag clears when memory recovers).
    pub fn engine_stop_requested(&self) -> bool {
        self.engine_stop_requested
    }

    /// The node stops: stop the distribution with it and do not restart it.
    pub fn stop(&mut self) -> std::io::Result<()> {
        self.wanted = false;
        self.next_start = None;
        self.running_since = None;
        match self.dist.stop() {
            Ok(()) => {
                self.state = DState::Stopped;
                self.reason = None;
                Ok(())
            }
            Err(e) => {
                self.state = DState::Stopping;
                self.reason = Some(format!("stop: {e}"));
                Err(e)
            }
        }
    }

    /// One step; returns when to tick next at the latest.
    pub fn tick(&mut self, now: Instant) -> Duration {
        let poll = Duration::from_secs(2);
        if !self.wanted {
            if self.state == DState::Stopping {
                let _ = self.stop(); // The reason and pending stop survive a failed retry.
            }
            return poll;
        }
        let running = match self.dist.running() {
            Ok(r) => r,
            Err(e) => {
                self.reason = Some(format!("wait: {e}"));
                return poll;
            }
        };
        if !running { self.running_since = None; }
        if self.state == DState::Running && !running {
            // It exited on its own (a WSL shutdown, a crash): start again with backoff.
            self.reason = Some("the distribution exited".into());
            self.state = DState::Waiting;
            self.next_start = Some(now + self.backoff.next_delay());
        }
        let available = self.mem.available_bytes();
        let committed = if running { self.dist.committed_bytes() } else { None };
        match memory_verdict(&self.policy, available, committed, running) {
            Verdict::StopDistribution(why) => {
                if let Err(e) = self.dist.stop() {
                    self.reason = Some(format!("stop: {e}"));
                } else {
                    self.running_since = None;
                    self.memory_stops = self.memory_stops.saturating_add(1);
                    self.state = DState::MemoryStopped;
                    self.reason = Some(why);
                }
                return poll;
            }
            Verdict::StopEngine(why) => {
                self.engine_stop_requested = true;
                self.state = DState::MemoryStopped;
                self.reason = Some(why);
                return poll;
            }
            Verdict::Ok => self.engine_stop_requested = false,
        }
        if self.state == DState::MemoryStopped {
            let recovered = available
                .map(|a| a >= self.policy.host_reserve_bytes.saturating_add(self.policy.restart_margin_bytes))
                .unwrap_or(false);
            if !recovered {
                return poll;
            }
            self.state = DState::Stopped;
        }
        if running {
            let since = self.running_since.get_or_insert(now);
            if now.saturating_duration_since(*since) >= Duration::from_secs(60) {
                self.backoff.reset();
            }
            self.state = DState::Running;
            return poll;
        }
        if self.next_start.is_some_and(|t| now < t) {
            return poll;
        }
        match self.dist.start() {
            Ok(()) => {
                self.state = DState::Running;
                self.next_start = None;
                self.running_since = Some(now);
                self.reason = None;
            }
            Err(e) => {
                // C4: a failed distribution never takes the node out; only its own state changes.
                self.state = DState::Waiting;
                self.reason = Some(format!("start: {e}"));
                self.next_start = Some(now + self.backoff.next_delay());
            }
        }
        poll
    }

    /// The lines `ragon node status` shows for the distribution: fixed keys, `none` when absent.
    pub fn status_lines(&mut self, now: Instant) -> String {
        let committed = self.dist.committed_bytes().map(|c| mb(c).to_string()).unwrap_or_default();
        let next = self.next_start.map(|t| t.saturating_duration_since(now).as_secs().to_string()).unwrap_or_default();
        render_status(&[
            ("sidecar_distribution", self.state.as_str().to_string()),
            ("sidecar_distribution_committed_mb", committed),
            ("sidecar_distribution_cap_mb", mb(self.policy.cap_bytes).to_string()),
            ("sidecar_distribution_memory_stops", self.memory_stops.to_string()),
            ("sidecar_distribution_next_start_s", next),
            ("sidecar_distribution_reason", self.reason.clone().unwrap_or_default().replace(['\r', '\n'], " ")),
        ])
    }
}

/// The `wsl.exe` arguments the production [`Distribution`] runs (W4): kept as data so a test can
/// pin them without a Windows box.
pub fn wsl_start_args(name: &str) -> Vec<String> {
    ["-d", name, "--exec", "/usr/bin/true"].iter().map(|s| s.to_string()).collect()
}
pub fn wsl_stop_args(name: &str) -> Vec<String> {
    vec!["--terminate".into(), name.into()]
}
pub fn wsl_running_args() -> Vec<String> {
    vec!["--list".into(), "--running".into(), "--quiet".into()]
}

/// Whether `wsl --list --running --quiet` output (UTF-16 decoded, one name per line) names `name`.
pub fn lists_running(output: &str, name: &str) -> bool {
    output.lines().map(|l| l.trim_matches(|c: char| c.is_whitespace() || c == '\u{0}' || c == '\u{feff}')).any(|l| l == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    const GB: u64 = 1 << 30;

    #[derive(Default)]
    struct Shared {
        running: bool,
        fail_start: bool,
        fail_stop: bool,
        starts: u32,
        stops: u32,
        committed: Option<u64>,
        available: Option<u64>,
    }
    #[derive(Clone, Default)]
    struct Fake(Rc<RefCell<Shared>>);
    impl Distribution for Fake {
        fn start(&mut self) -> std::io::Result<()> {
            let mut s = self.0.borrow_mut();
            s.starts += 1;
            if s.fail_start {
                return Err(std::io::Error::other("wsl: not enabled"));
            }
            s.running = true;
            Ok(())
        }
        fn stop(&mut self) -> std::io::Result<()> {
            let mut s = self.0.borrow_mut();
            s.stops += 1;
            if s.fail_stop { return Err(std::io::Error::other("busy")); }
            s.running = false;
            Ok(())
        }
        fn running(&mut self) -> std::io::Result<bool> {
            Ok(self.0.borrow().running)
        }
        fn committed_bytes(&mut self) -> Option<u64> {
            self.0.borrow().committed
        }
    }
    impl HostMemory for Fake {
        fn available_bytes(&mut self) -> Option<u64> {
            self.0.borrow().available
        }
    }

    fn rig() -> (Fake, DistributionSupervisor<Fake, Fake>, Instant) {
        let f = Fake::default();
        {
            let mut s = f.0.borrow_mut();
            s.available = Some(40 * GB);
            s.committed = Some(3 * GB);
        }
        let sup = DistributionSupervisor::new(f.clone(), f.clone(), MemoryPolicy::new(8 * GB, 5 * GB));
        (f, sup, Instant::now())
    }

    #[test]
    fn starts_at_boot_and_stops_with_the_node() {
        let (f, mut sup, t0) = rig();
        sup.tick(t0);
        assert_eq!(sup.state(), DState::Running);
        assert!(f.0.borrow().running);
        sup.stop().unwrap();
        assert!(!f.0.borrow().running);
        assert_eq!(sup.state(), DState::Stopped);
        sup.tick(t0 + Duration::from_secs(5));
        assert_eq!(f.0.borrow().starts, 1, "a stopped node does not restart it");
    }

    #[test]
    fn retries_shutdown_without_restarting() {
        let (f, mut sup, t) = rig();
        sup.tick(t);
        f.0.borrow_mut().fail_stop = true;
        assert!(sup.stop().is_err());
        assert_ne!(sup.state(), DState::Stopped);
        assert!(sup.status_lines(t).contains("busy"));
        f.0.borrow_mut().fail_stop = false;
        sup.tick(t + Duration::from_secs(2));
        sup.tick(t + Duration::from_secs(4));
        assert_eq!(sup.state(), DState::Stopped);
        assert!(!f.0.borrow().running);
        assert_eq!((f.0.borrow().stops, f.0.borrow().starts), (2, 1));
    }

    #[test]
    fn repeated_exits_back_off_until_sustained_health() {
        let (f, mut sup, t) = rig();
        let tick = |sup: &mut DistributionSupervisor<Fake, Fake>, seconds| {
            sup.tick(t + Duration::from_secs(seconds));
        };
        tick(&mut sup, 0);
        f.0.borrow_mut().running = false;
        tick(&mut sup, 1);
        tick(&mut sup, 3);
        tick(&mut sup, 4);
        f.0.borrow_mut().running = false;
        tick(&mut sup, 5);
        tick(&mut sup, 7);
        assert_eq!(f.0.borrow().starts, 2);
        tick(&mut sup, 9);
        tick(&mut sup, 70);
        f.0.borrow_mut().running = false;
        tick(&mut sup, 71);
        tick(&mut sup, 73);
        assert_eq!(f.0.borrow().starts, 4);
    }

    #[test]
    fn a_failed_start_backs_off_and_never_asks_for_the_engine() {
        let (f, mut sup, t0) = rig();
        f.0.borrow_mut().fail_start = true;
        sup.tick(t0);
        assert_eq!(sup.state(), DState::Waiting);
        assert!(!sup.engine_stop_requested());
        sup.tick(t0 + Duration::from_secs(1));
        assert_eq!(f.0.borrow().starts, 1, "still inside the backoff");
        sup.tick(t0 + Duration::from_secs(3));
        assert_eq!(f.0.borrow().starts, 2);
        f.0.borrow_mut().fail_start = false;
        sup.tick(t0 + Duration::from_secs(10));
        assert_eq!(sup.state(), DState::Running);
        let text = sup.status_lines(t0);
        assert!(text.contains("sidecar_distribution: running\n"));
        assert!(text.contains("sidecar_distribution_reason: none\n"));
    }

    #[test]
    fn an_exit_on_its_own_is_restarted() {
        let (f, mut sup, t0) = rig();
        sup.tick(t0);
        f.0.borrow_mut().running = false;
        sup.tick(t0 + Duration::from_secs(1));
        assert_eq!(sup.state(), DState::Waiting);
        sup.tick(t0 + Duration::from_secs(10));
        assert_eq!(sup.state(), DState::Running);
    }

    #[test]
    fn past_its_cap_it_stops_and_the_engine_is_not_asked() {
        let (f, mut sup, t0) = rig();
        sup.tick(t0);
        f.0.borrow_mut().committed = Some(6 * GB);
        sup.tick(t0 + Duration::from_secs(1));
        assert_eq!(sup.state(), DState::MemoryStopped);
        assert!(!sup.engine_stop_requested());
        assert!(sup.status_lines(t0).contains("over its cap 5120 MB"));
    }

    #[test]
    fn a_shortage_stops_the_distribution_before_the_engine() {
        let (f, mut sup, t0) = rig();
        sup.tick(t0);
        f.0.borrow_mut().available = Some(4 * GB);
        sup.tick(t0 + Duration::from_secs(1));
        assert_eq!(sup.state(), DState::MemoryStopped);
        assert!(!f.0.borrow().running);
        assert!(!sup.engine_stop_requested(), "the distribution goes first");
        sup.tick(t0 + Duration::from_secs(3));
        assert!(sup.engine_stop_requested(), "still short with the distribution down: the engine");
        f.0.borrow_mut().available = Some(40 * GB);
        sup.tick(t0 + Duration::from_secs(5));
        assert!(!sup.engine_stop_requested());
        assert_eq!(sup.state(), DState::Running);
    }

    #[test]
    fn no_flapping_inside_the_restart_margin() {
        let (f, mut sup, t0) = rig();
        sup.tick(t0);
        f.0.borrow_mut().available = Some(4 * GB);
        sup.tick(t0 + Duration::from_secs(1));
        f.0.borrow_mut().available = Some(9 * GB); // over the reserve, under reserve + margin
        sup.tick(t0 + Duration::from_secs(3));
        assert_eq!(sup.state(), DState::MemoryStopped);
        assert_eq!(f.0.borrow().starts, 1);
        f.0.borrow_mut().available = Some(11 * GB);
        sup.tick(t0 + Duration::from_secs(5));
        assert_eq!(sup.state(), DState::Running);
    }

    #[test]
    fn an_unreadable_memory_stops_nothing() {
        let p = MemoryPolicy::new(8 * GB, 5 * GB);
        assert_eq!(memory_verdict(&p, None, None, true), Verdict::Ok);
        assert_eq!(memory_verdict(&p, None, None, false), Verdict::Ok);
        let (f, mut sup, t0) = rig();
        f.0.borrow_mut().available = None;
        f.0.borrow_mut().committed = None;
        sup.tick(t0);
        assert_eq!(sup.state(), DState::Running);
    }

    #[test]
    fn status_lines_have_fixed_keys() {
        let (_f, mut sup, t0) = rig();
        sup.tick(t0);
        let keys: Vec<String> = crate::core::parse_status(&sup.status_lines(t0)).into_iter().map(|(k, _)| k).collect();
        assert_eq!(
            keys,
            [
                "sidecar_distribution",
                "sidecar_distribution_committed_mb",
                "sidecar_distribution_cap_mb",
                "sidecar_distribution_memory_stops",
                "sidecar_distribution_next_start_s",
                "sidecar_distribution_reason"
            ]
        );
    }

    #[test]
    fn wsl_arguments_and_the_running_list() {
        assert_eq!(wsl_stop_args("Ragon"), ["--terminate", "Ragon"]);
        assert_eq!(wsl_start_args("Ragon")[..2], ["-d", "Ragon"]);
        assert!(lists_running("\u{feff}Ragon\r\nUbuntu\r\n", "Ragon"));
        assert!(!lists_running("RagonOld\r\n", "Ragon"));
        assert!(!lists_running("", "Ragon"));
    }
}
