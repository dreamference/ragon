//! The engine's memory watchdog (specs/DREAMFERENCE_RAGON_WINDOWS_ARM.md §9.2-§9.4, gate row G15
//! of specs/DREAMFERENCE_WINDOWS_NODE.md). Windows has no PSI and no OOM killer: when memory runs
//! short it pages to disk and trims working sets, and a node that keeps loading or serving a model
//! into that slows the whole desktop to a crawl. The engine's own check refuses a load that does
//! not fit when it starts; this watches while it loads and serves.
//!
//! A thread reads the available physical memory every [`SAMPLE`]. When it has stayed under the
//! floor ([`FLOOR_BYTES`]) for [`HOLD`] while the engine runs, the thread terminates the engine's
//! Job Object: the engine and everything it started die, nothing else does (the sidecars and the
//! job runner have Job Objects of their own, and the supervisor stays). The supervisor then
//! restarts the engine with its usual backoff, but [`Guarded`] holds every start until the
//! available memory is back above the floor plus a margin, so a shortage that something else
//! caused is not met by loading the model into it again.
//!
//! The rule, the start gate and one sampling step are plain code, tested on every platform; the
//! reader ([`available_memory`]) and the kill (the engine's Job Object, src/windows_job.rs) are
//! Windows'. The spec's second trigger, the engine's DXGI usage against its budget, is not read:
//! the engine sizes its KV pool from that budget and refuses a start that does not fit, and the
//! pool does not grow while it serves.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::core::Engine;

/// Available physical memory under this, for [`HOLD`], kills the engine (§9.3: 8 GB).
pub const FLOOR_BYTES: u64 = 8 << 30;
/// A held start waits until the available memory is this much above the floor.
pub const RESUME_MARGIN_BYTES: u64 = 2 << 30;
/// How long the memory must stay short before the kill (§9.3: 3 s).
pub const HOLD: Duration = Duration::from_secs(3);
/// How often the thread reads the available memory.
pub const SAMPLE: Duration = Duration::from_millis(500);
/// The exit code the engine's processes get from the watchdog's kill ("MW"), so `server status`'s
/// `last_exit` tells a memory kill from a crash.
pub const EXIT_MEMORY: u32 = 0x4D57;

/// Where the watchdog trips and where a held start may go ahead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Thresholds {
    pub floor: u64,
    pub resume: u64,
    pub hold: Duration,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self { floor: FLOOR_BYTES, resume: FLOOR_BYTES + RESUME_MARGIN_BYTES, hold: HOLD }
    }
}

/// `bytes` in GiB with one decimal, for the log and `server status`.
pub fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64)
}

/// The trip rule: memory short for the whole hold, measured from the first short reading. A
/// reading at or above the floor starts the count again, and so does a trip.
#[derive(Debug)]
pub struct Watch {
    thresholds: Thresholds,
    short_since: Option<Instant>,
}

impl Watch {
    pub fn new(thresholds: Thresholds) -> Self {
        Self { thresholds, short_since: None }
    }

    /// Forgets a shortage in progress (the engine is not running, so there is nothing to kill).
    pub fn reset(&mut self) {
        self.short_since = None;
    }

    /// One reading of the available memory at `now`; `Some(why)` when the engine is to be killed.
    pub fn step(&mut self, now: Instant, available: u64) -> Option<String> {
        if available >= self.thresholds.floor {
            self.short_since = None;
            return None;
        }
        let since = *self.short_since.get_or_insert(now);
        if now.saturating_duration_since(since) < self.thresholds.hold {
            return None;
        }
        self.short_since = None;
        Some(format!(
            "available memory {} under {} for {} s",
            gib(available),
            gib(self.thresholds.floor),
            self.thresholds.hold.as_secs()
        ))
    }
}

/// Why the engine may not start now, if it may not: the available memory is under the resume
/// mark. A machine whose memory cannot be read is not held (the engine's own check still runs).
pub fn start_refusal(available: Option<u64>, thresholds: &Thresholds) -> Option<String> {
    let available = available?;
    (available < thresholds.resume).then(|| {
        format!(
            "memory: {} available; the engine starts again at {} or more",
            gib(available),
            gib(thresholds.resume)
        )
    })
}

/// What reads the available physical memory: [`available_memory`] in production.
pub type Reader = Box<dyn Fn() -> Option<u64> + Send>;

/// The engine, with every start held while memory is short. A held start is an error to the
/// supervisor, which keeps the reason as `last_error` and tries again after its backoff.
pub struct Guarded<E: Engine> {
    pub inner: E,
    thresholds: Thresholds,
    read: Reader,
}

impl<E: Engine> Guarded<E> {
    pub fn new(inner: E, thresholds: Thresholds, read: Reader) -> Self {
        Self { inner, thresholds, read }
    }
}

impl<E: Engine> Engine for Guarded<E> {
    fn start(&mut self) -> io::Result<u32> {
        if let Some(why) = start_refusal((self.read)(), &self.thresholds) {
            return Err(io::Error::other(why));
        }
        self.inner.start()
    }

    fn try_wait(&mut self) -> io::Result<Option<i32>> {
        self.inner.try_wait()
    }

    fn kill(&mut self) -> io::Result<()> {
        self.inner.kill()
    }
}

/// What the watchdog kills: the engine's Job Object on Windows.
pub trait Kill: Send {
    /// Whether the engine (anything in its job) is running.
    fn active(&self) -> bool;
    /// Kills everything in the engine's job with `exit_code`.
    fn kill(&self, exit_code: u32) -> io::Result<()>;
}

/// One sampling step: reads, applies the rule while the engine runs, kills on a trip. Returns the
/// line to log, if any.
pub fn sample(watch: &mut Watch, now: Instant, read: &dyn Fn() -> Option<u64>, target: &dyn Kill) -> Option<String> {
    if !target.active() {
        watch.reset();
        return None;
    }
    let why = watch.step(now, read()?)?;
    Some(match target.kill(EXIT_MEMORY) {
        Ok(()) => format!("memory watchdog: killed the engine: {why}"),
        Err(e) => format!("memory watchdog: {why}, and the engine's kill failed: {e}"),
    })
}

/// The watchdog thread; dropping it stops and joins the thread.
pub struct Watchdog {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Watchdog {
    /// Starts the thread: [`sample`] every `every` until dropped, each line to `say`.
    pub fn spawn<K: Kill + 'static>(
        target: K,
        read: Reader,
        thresholds: Thresholds,
        every: Duration,
        say: Box<dyn Fn(&str) + Send>,
    ) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::Builder::new().name("memory-watchdog".into()).spawn(move || {
            raise_priority();
            let mut watch = Watch::new(thresholds);
            while !flag.load(Ordering::SeqCst) {
                if let Some(line) = sample(&mut watch, Instant::now(), &*read, &target) {
                    say(&line);
                }
                std::thread::sleep(every);
            }
        })?;
        Ok(Self { stop, thread: Some(thread) })
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The watchdog's thread runs above normal priority, so a busy machine still gives it its turn.
fn raise_priority() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
        // SAFETY: the pseudo-handle of the calling thread.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
    }
}

/// The available physical memory (`GlobalMemoryStatusEx`'s `ullAvailPhys`); `None` where it is
/// not read (not Windows) or the call fails.
pub fn available_memory() -> Option<u64> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: a zeroed MEMORYSTATUSEX with its length set is what the call expects.
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 {
            return Some(status.ullAvailPhys);
        }
        None
    }
    #[cfg(not(windows))]
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Policy, Probe, State, Supervisor};
    use std::sync::Mutex;
    use std::sync::atomic::AtomicU64;

    const GIB: u64 = 1 << 30;

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn memory_short_for_the_whole_hold_trips_and_a_dip_does_not() {
        let mut watch = Watch::new(Thresholds::default());
        let t0 = Instant::now();
        assert_eq!(watch.step(at(t0, 0), 7 * GIB), None);
        assert_eq!(watch.step(at(t0, 2_500), 7 * GIB), None);
        assert_eq!(watch.step(at(t0, 2_900), 9 * GIB), None, "back above the floor: the count starts again");
        assert_eq!(watch.step(at(t0, 3_100), 7 * GIB), None);
        assert_eq!(watch.step(at(t0, 6_000), 6 * GIB), None);
        let why = watch.step(at(t0, 6_100), 6 * GIB).unwrap_or_default();
        assert_eq!(why, "available memory 6.0 GiB under 8.0 GiB for 3 s");
        assert_eq!(watch.step(at(t0, 6_200), 6 * GIB), None, "a trip starts the count again");
        assert!(watch.step(at(t0, 9_200), 6 * GIB).is_some());
    }

    #[test]
    fn exactly_the_floor_is_not_short() {
        let mut watch = Watch::new(Thresholds { hold: Duration::ZERO, ..Thresholds::default() });
        assert_eq!(watch.step(Instant::now(), FLOOR_BYTES), None);
        assert!(watch.step(Instant::now(), FLOOR_BYTES - 1).is_some());
    }

    #[test]
    fn a_start_waits_for_the_resume_mark_and_an_unreadable_machine_is_not_held() {
        let t = Thresholds::default();
        assert_eq!(start_refusal(None, &t), None);
        assert_eq!(start_refusal(Some(10 * GIB), &t), None);
        let why = start_refusal(Some(9 * GIB), &t).unwrap_or_default();
        assert_eq!(why, "memory: 9.0 GiB available; the engine starts again at 10.0 GiB or more");
    }

    struct FakeTarget {
        active: bool,
        kills: Mutex<Vec<u32>>,
        fail: bool,
    }

    impl Kill for FakeTarget {
        fn active(&self) -> bool {
            self.active
        }
        fn kill(&self, exit_code: u32) -> io::Result<()> {
            self.kills.lock().unwrap().push(exit_code);
            if self.fail { Err(io::Error::other("access denied")) } else { Ok(()) }
        }
    }

    #[test]
    fn the_watchdog_kills_the_engine_only_while_it_runs() {
        let t = Thresholds { hold: Duration::ZERO, ..Thresholds::default() };
        let short = || Some(7 * GIB);
        let idle = FakeTarget { active: false, kills: Mutex::new(Vec::new()), fail: false };
        let mut watch = Watch::new(t);
        assert_eq!(sample(&mut watch, Instant::now(), &short, &idle), None);
        assert!(idle.kills.lock().unwrap().is_empty());

        let running = FakeTarget { active: true, kills: Mutex::new(Vec::new()), fail: false };
        let line = sample(&mut watch, Instant::now(), &short, &running).unwrap_or_default();
        assert_eq!(line, "memory watchdog: killed the engine: available memory 7.0 GiB under 8.0 GiB for 0 s");
        assert_eq!(*running.kills.lock().unwrap(), vec![EXIT_MEMORY]);

        assert_eq!(sample(&mut watch, Instant::now(), &|| None, &running), None, "an unreadable figure kills nothing");
        assert_eq!(sample(&mut watch, Instant::now(), &|| Some(20 * GIB), &running), None);

        let stuck = FakeTarget { active: true, kills: Mutex::new(Vec::new()), fail: true };
        let line = sample(&mut watch, Instant::now(), &short, &stuck).unwrap_or_default();
        assert!(line.ends_with("and the engine's kill failed: access denied"), "{line}");
    }

    #[test]
    fn a_shortage_held_through_the_hold_is_not_cut_short_by_the_engine_stopping() {
        let mut watch = Watch::new(Thresholds::default());
        let running = FakeTarget { active: true, kills: Mutex::new(Vec::new()), fail: false };
        let idle = FakeTarget { active: false, kills: Mutex::new(Vec::new()), fail: false };
        let t0 = Instant::now();
        let short = || Some(7 * GIB);
        assert_eq!(sample(&mut watch, at(t0, 0), &short, &running), None);
        assert_eq!(sample(&mut watch, at(t0, 2_000), &short, &idle), None);
        assert_eq!(sample(&mut watch, at(t0, 3_500), &short, &running), None, "the engine restarted: a new count");
        assert!(sample(&mut watch, at(t0, 6_500), &short, &running).is_some());
    }

    #[derive(Clone, Default)]
    struct World {
        starts: Arc<AtomicU64>,
        running: Arc<AtomicBool>,
    }

    struct FakeEngine(World);

    impl Engine for FakeEngine {
        fn start(&mut self) -> io::Result<u32> {
            self.0.starts.fetch_add(1, Ordering::SeqCst);
            self.0.running.store(true, Ordering::SeqCst);
            Ok(42)
        }
        fn try_wait(&mut self) -> io::Result<Option<i32>> {
            Ok((!self.0.running.load(Ordering::SeqCst)).then_some(EXIT_MEMORY as i32))
        }
        fn kill(&mut self) -> io::Result<()> {
            self.0.running.store(false, Ordering::SeqCst);
            Ok(())
        }
    }

    struct Answers;

    impl Probe for Answers {
        fn healthy(&mut self) -> bool {
            true
        }
    }

    #[test]
    fn after_a_memory_kill_the_supervisor_restarts_the_engine_only_when_memory_is_back() {
        let world = World::default();
        let available = Arc::new(AtomicU64::new(40 * GIB));
        let reading = available.clone();
        let engine = Guarded::new(
            FakeEngine(world.clone()),
            Thresholds::default(),
            Box::new(move || Some(reading.load(Ordering::SeqCst))),
        );
        let mut sup = Supervisor::new(engine, Answers, Policy::default());
        let t0 = Instant::now();
        sup.tick(t0);
        sup.tick(at(t0, 100));
        assert_eq!(sup.state(), State::Healthy);

        // The watchdog's kill: the engine's job is gone and memory is short.
        available.store(6 * GIB, Ordering::SeqCst);
        world.running.store(false, Ordering::SeqCst);
        sup.tick(at(t0, 200));
        let snap = sup.snapshot(at(t0, 200));
        assert_eq!((snap.state, snap.last_exit), (State::Waiting, Some(EXIT_MEMORY as i32)));

        // Every start while short is held, with the reason in last_error.
        for second in 1..=60 {
            sup.tick(at(t0, 200 + second * 1_000));
        }
        assert_eq!(world.starts.load(Ordering::SeqCst), 1);
        let snap = sup.snapshot(at(t0, 60_200));
        assert_eq!(snap.state, State::Waiting);
        assert!(snap.last_error.unwrap_or_default().starts_with("start: memory: 6.0 GiB available"));

        // Memory back: the next due start goes ahead.
        available.store(12 * GIB, Ordering::SeqCst);
        for second in 61..=100 {
            sup.tick(at(t0, 200 + second * 1_000));
        }
        assert_eq!(world.starts.load(Ordering::SeqCst), 2);
        assert_eq!(sup.state(), State::Healthy);
    }

    /// The real kill path: the watchdog's handle terminates the engine's job with [`EXIT_MEMORY`],
    /// the supervisor's handle then sees the exit, and the same handle serves the next start.
    #[cfg(windows)]
    #[test]
    fn on_windows_the_watchdog_handle_kills_the_engine_job_across_restarts() {
        use crate::process::ChildEngine;
        let program = std::path::PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into()));
        let args = ["/c", "ping", "-n", "60", "127.0.0.1"].map(String::from).to_vec();
        let mut engine = ChildEngine::new(program, args, None).expect("engine");
        let target = engine.watchdog_target().expect("duplicate");
        assert!(!target.active(), "nothing runs before the first start");
        for _ in 0..2 {
            engine.start().expect("start");
            assert!(target.active());
            target.kill(EXIT_MEMORY).expect("kill");
            let started = Instant::now();
            let code = loop {
                if let Some(code) = engine.try_wait().expect("wait") {
                    break code;
                }
                assert!(started.elapsed() < Duration::from_secs(10), "the engine survived the kill");
                std::thread::sleep(Duration::from_millis(50));
            };
            assert_eq!(code, EXIT_MEMORY as i32);
            // The job's count drops as each of its processes finishes terminating.
            while target.active() {
                assert!(started.elapsed() < Duration::from_secs(10), "a process of the job survived the kill");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    #[test]
    fn the_thread_stops_when_dropped() {
        struct Idle;
        impl Kill for Idle {
            fn active(&self) -> bool {
                false
            }
            fn kill(&self, _: u32) -> io::Result<()> {
                Ok(())
            }
        }
        let dog = Watchdog::spawn(Idle, Box::new(|| Some(0)), Thresholds::default(), Duration::from_millis(5), Box::new(|_| {}));
        let started = Instant::now();
        drop(dog.expect("spawn"));
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
