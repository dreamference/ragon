//! The node's sidecars under one supervisor (0.9.11 Windows bar rows W9-W12; owner answers Q27-Q32,
//! Q40, Q81-Q84). Each sidecar is a [`core::Supervisor`] of its own, so it starts, is probed and
//! is restarted with the engine's backoff; the fleet adds what the owner asked of sidecars only:
//!
//! - **Crash loop (Q82):** a sidecar that fails [`CRASH_LOOP_FAILURES`] times within
//!   [`CRASH_LOOP_WINDOW`] is stopped and its status line says why. The window is counted here,
//!   not from the backoff: a sidecar that dies every two minutes resets the backoff each time.
//! - **Port taken (Q83):** before each start every port is checked; one taken by another program is
//!   refused with the port and the program named and the setting that moves it. The sidecar is not
//!   moved to another port; it starts by itself once the port is free (checked every
//!   [`PORT_RECHECK`]).
//! - **Memory share (Q29):** a sidecar over its share for [`OVER_SHARE_SAMPLES`] samples in a row is
//!   restarted (and that counts as a failure).
//! - **Shed order (Q31):** when the machine's available memory stays under [`SHED_BELOW_BYTES`]
//!   (above the engine watchdog's floor, src/host_watch.rs, which it leaves alone) the running
//!   sidecar with the lowest shed rank is stopped, one every [`SHED_SETTLE`]; they come back,
//!   highest rank first, once memory has stayed above [`UNSHED_ABOVE_BYTES`] for [`UNSHED_HOLD`].
//! - **On demand (Q30):** a sidecar whose tier starts it on demand waits for a start request; its
//!   exit with [`sidecar::EXIT_IDLE`] is an idle stop, not a failure.
//! - **GPU (W10):** a sidecar with a `gpu` reserve is granted it at each start while the reserves
//!   of the running ones fit the policy's `gpu_budget_mb`, and placed off the GPU otherwise
//!   (`{gpu_device}` = `cpu`, `RAGON_SIDECAR_GPU=denied`); its exit or stop gives the reserve back.
//! - **Switch (#1008, `ragon node remote setup` and `remove`):** a sidecar switched off in the
//!   settings is held off; a start request for it reads the settings' switch again
//!   ([`Fleet::with_switch`]) and, when they now say on, starts it if its ports are free of every
//!   sidecar switched on and its share fits the tier's budget with the fleet as it runs
//!   ([`Fleet::with_budget`]); a stop request for one the settings now switch off holds it off.
//!   Only the switch is taken: a port or share the settings also change waits for the next start.
//! - **Status (Q32):** one line per sidecar, `<Label> (<id>): <state>[, detail]`, the Linux node's
//!   form, and the Admin page's card fields.
//!
//! No I/O of its own: processes, probes, the port check and the memory readers come in as traits
//! or functions and the clock as an argument, so every rule is tested on every platform.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::core::{self, Engine, Probe, State, Supervisor};
use crate::json::Value;
use crate::sidecar::{self, Bind, EXIT_CONFIG, EXIT_IDLE, Network, Plan, StartMode, Tier};

/// Failures within [`CRASH_LOOP_WINDOW`] that stop a sidecar (Q82: five in ten minutes).
pub const CRASH_LOOP_FAILURES: usize = 5;
pub const CRASH_LOOP_WINDOW: Duration = Duration::from_secs(600);
/// How often a sidecar refused for a taken port looks at the port again.
pub const PORT_RECHECK: Duration = Duration::from_secs(30);
/// How often a sidecar that exited with [`EXIT_CONFIG`] (awaiting setup) is started again to see whether its
/// configuration has appeared. A start request does so at once.
pub const CONFIG_RECHECK: Duration = Duration::from_secs(60);
/// How often each sidecar's memory is read.
pub const MEMORY_SAMPLE: Duration = Duration::from_secs(5);
/// Samples in a row over its share that restart a sidecar.
pub const OVER_SHARE_SAMPLES: u32 = 3;
/// Available memory under this (for [`SHED_HOLD`]) sheds a sidecar: the engine watchdog's floor
/// (8 GiB) plus 4 GiB, so the sidecars go before the engine does.
pub const SHED_BELOW_BYTES: u64 = crate::host_watch::FLOOR_BYTES + (4 << 30);
pub const SHED_HOLD: Duration = Duration::from_secs(3);
/// Time between two sheds, so the first one's memory is seen back before a second goes.
pub const SHED_SETTLE: Duration = Duration::from_secs(10);
/// Shed sidecars come back once available memory stays above this for [`UNSHED_HOLD`].
pub const UNSHED_ABOVE_BYTES: u64 = SHED_BELOW_BYTES + (4 << 30);
pub const UNSHED_HOLD: Duration = Duration::from_secs(60);

/// Who holds a port: what the "port taken" refusal names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortOwner {
    pub pid: Option<u32>,
    pub program: Option<String>,
}

/// `Some(owner)` when the port cannot be listened on; `None` when it is free.
pub type PortCheck = Arc<dyn Fn(u16, Bind) -> Option<PortOwner> + Send + Sync>;
/// A process's memory in bytes (its private commit on Windows, its resident set on Linux).
pub type MemoryOf = Arc<dyn Fn(u32) -> Option<u64> + Send + Sync>;
/// A healthy sidecar's own detail (its optional `GET /status` answer, interface page I2).
pub type DetailOf = Arc<dyn Fn(&Plan) -> Option<String> + Send + Sync>;
/// Whether the settings switch a sidecar on now, read again at each start or stop request
/// ([`crate::sidecar::switched_on`]); an error when they cannot be read.
pub type SwitchOf = Arc<dyn Fn(&str) -> Result<bool, String> + Send + Sync>;
/// How often a healthy sidecar's detail is asked again.
pub const DETAIL_SAMPLE: Duration = Duration::from_secs(30);

/// The process a sidecar runs as, and its health check, made from its plan.
pub type Made = (Box<dyn Engine + Send>, Box<dyn Probe + Send>);

impl Engine for Box<dyn Engine + Send> {
    fn start(&mut self) -> std::io::Result<u32> {
        (**self).start()
    }
    fn try_wait(&mut self) -> std::io::Result<Option<i32>> {
        (**self).try_wait()
    }
    fn kill(&mut self) -> std::io::Result<()> {
        (**self).kill()
    }
    fn ask_to_end(&mut self) {
        (**self).ask_to_end()
    }
    fn place(&mut self, gpu: bool) {
        (**self).place(gpu)
    }
}

impl Probe for Box<dyn Probe + Send> {
    fn healthy(&mut self) -> bool {
        (**self).healthy()
    }
}

/// Why a sidecar is held stopped (none while the core supervisor runs it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hold {
    None,
    /// Switched off in the settings.
    Off,
    /// Started on demand and not asked for (or stopped idle).
    Demand,
    /// Stopped by a stop request.
    Requested,
    /// Stopped after the crash-loop rule; the reason.
    CrashLoop(String),
    /// A port is taken, or the start waits for what it is handed (the forge's LAN browse,
    /// [`crate::sidecar_run::Browse`]); the refusal and when to look again.
    PortTaken(String, Instant),
    /// Installed but not configured (it exited with [`EXIT_CONFIG`]): not a failure, no backoff restart;
    /// the line and when to start it again.
    Config(String, Instant),
    /// Shed for memory; the line.
    Shed(String),
}

/// The GPU memory the running sidecars' reserves hold, against the policy's `gpu_budget_mb`.
#[derive(Debug, Default)]
pub struct GpuLedger {
    budget_mb: u64,
    held: BTreeMap<String, u64>,
}

impl GpuLedger {
    /// Grants ID's reserve when it fits beside the others' (its own earlier grant given back first).
    fn grant(&mut self, id: &str, mb: u64) -> bool {
        self.held.remove(id);
        let fits = self.held.values().sum::<u64>() + mb <= self.budget_mb;
        if fits {
            self.held.insert(id.to_string(), mb);
        }
        fits
    }

    fn release(&mut self, id: &str) {
        self.held.remove(id);
    }
}

/// The engine wrapper that checks the ports, and places a GPU reserve, before each start.
struct Gate {
    inner: Box<dyn Engine + Send>,
    ports: Vec<(u16, Bind)>,
    check: PortCheck,
    remedy: Vec<String>,
    refusal: Option<String>,
    last_pid: Option<u32>,
    /// Starts handed to the process (a start refused for a taken port is not one).
    attempts: u64,
    id: String,
    /// The plan's `gpu` reserve, MiB.
    reserve_mb: Option<u64>,
    /// The fleet's ledger, when the policy has a GPU budget (without one every reserve is granted).
    gpu: Option<Arc<Mutex<GpuLedger>>>,
    /// Whether the running start holds its reserve (`None`: no reserve, or not running).
    placed: Option<bool>,
}

impl Gate {
    fn give_back(&mut self) {
        if let Some(ledger) = &self.gpu {
            ledger.lock().unwrap_or_else(|e| e.into_inner()).release(&self.id);
        }
        self.placed = None;
    }
}

impl Engine for Gate {
    fn start(&mut self) -> std::io::Result<u32> {
        for ((port, bind), remedy) in self.ports.iter().zip(&self.remedy) {
            let Some(owner) = (self.check)(*port, *bind) else { continue };
            // Our own instance that is still going away is not "another program".
            if owner.pid.is_some() && owner.pid == self.last_pid {
                return Err(std::io::Error::new(std::io::ErrorKind::AddrInUse, format!("port {port} still held by the last run")));
            }
            let program = owner.program.as_deref().unwrap_or("another program");
            let pid = owner.pid.map(|p| format!(" (pid {p})")).unwrap_or_default();
            let message = format!("port {port} is taken by {program}{pid}; {remedy}");
            self.refusal = Some(message.clone());
            return Err(std::io::Error::new(std::io::ErrorKind::AddrInUse, message));
        }
        self.attempts += 1;
        if let Some(mb) = self.reserve_mb {
            let granted = match &self.gpu {
                Some(ledger) => ledger.lock().unwrap_or_else(|e| e.into_inner()).grant(&self.id, mb),
                None => true,
            };
            self.placed = Some(granted);
            self.inner.place(granted);
        }
        let pid = match self.inner.start() {
            Ok(pid) => pid,
            Err(e) => {
                self.give_back();
                // A start that waits for what it is handed (`WouldBlock`: no LAN browse to trust yet)
                // never reached a process: refused like a taken port, held and looked at again.
                if e.kind() == std::io::ErrorKind::WouldBlock {
                    self.attempts -= 1;
                    self.refusal = Some(e.to_string());
                }
                return Err(e);
            }
        };
        self.last_pid = Some(pid);
        Ok(pid)
    }
    fn try_wait(&mut self) -> std::io::Result<Option<i32>> {
        let exited = self.inner.try_wait();
        if matches!(exited, Ok(Some(_))) {
            self.give_back();
        }
        exited
    }
    fn kill(&mut self) -> std::io::Result<()> {
        let killed = self.inner.kill();
        self.give_back();
        killed
    }
    fn ask_to_end(&mut self) {
        self.inner.ask_to_end()
    }
}

/// One sidecar.
pub struct Member {
    pub plan: Plan,
    sup: Supervisor<Gate, Box<dyn Probe + Send>>,
    hold: Hold,
    pid: Option<u32>,
    /// Failures counted so far (starts that did not stay up), and when each recent one happened.
    failures_seen: u64,
    failures: VecDeque<Instant>,
    over_share: u32,
    memory: Option<u64>,
    sampled_share_bytes: u64,
    /// What the sidecar says of itself (`GET /status`), shown while it is healthy.
    detail: Option<String>,
    /// Why it was last restarted by the fleet itself (over its share), shown while it runs.
    note: Option<String>,
    /// Why the settings switched it on and it was not started (a port, the budget), shown while off.
    switch_refused: Option<String>,
}

impl Member {
    pub fn hold(&self) -> &Hold {
        &self.hold
    }

    pub fn state(&self) -> State {
        self.sup.state()
    }

    pub fn running(&self) -> bool {
        matches!(self.sup.state(), State::Starting | State::Healthy | State::Unhealthy)
    }

    /// Starts not followed by a run that is still going: every exit, kill and failed start.
    fn failures_total(&mut self) -> u64 {
        let running = u64::from(self.running());
        self.sup.engine().attempts.saturating_sub(running)
    }

    /// Runs, or waits only for its port to free (a retry is pending).
    fn wants_to_run(&self) -> bool {
        matches!(self.hold, Hold::None | Hold::PortTaken(..) | Hold::Config(..))
    }

    fn hold_with(&mut self, hold: Hold) {
        self.sup.stop();
        self.pid = None;
        self.memory = None;
        self.sampled_share_bytes = self.plan.share_bytes;
        self.detail = None;
        self.over_share = 0;
        self.hold = hold;
    }

    fn release(&mut self) {
        self.hold = Hold::None;
        self.failures_seen = self.failures_total();
        self.sup.resume();
    }
}

/// What a start or stop request answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Done,
    Refused(String),
}

/// The sidecars of one node.
pub struct Fleet {
    members: Vec<Member>,
    memory_of: Option<MemoryOf>,
    detail_of: Option<DetailOf>,
    detail_at: Option<Instant>,
    available: Option<Box<dyn FnMut() -> Option<u64> + Send>>,
    airgapped: Option<bool>,
    /// Shared with the processes, which pass it as `RAGON_AIRGAPPED` at each start.
    airgap_flag: Arc<AtomicBool>,
    sampled_at: Option<Instant>,
    short_since: Option<Instant>,
    plenty_since: Option<Instant>,
    last_shed_change: Option<Instant>,
    /// Each member's state as last reported by [`Fleet::changes`].
    told: Vec<String>,
    switch_of: Option<SwitchOf>,
    /// The node's tier and the policy's `budget_mb` for it, which a sidecar switched on must fit.
    budget: Option<(Tier, u64)>,
}

impl Fleet {
    /// The fleet for `plans`; `make` turns a plan into its process and health check.
    pub fn new(plans: Vec<Plan>, mut make: impl FnMut(&Plan) -> Made, check: PortCheck) -> Fleet {
        let members = plans
            .into_iter()
            .map(|plan| {
                let (engine, probe) = make(&plan);
                let gate = Gate {
                    inner: engine,
                    ports: plan.ports.iter().map(|p| (p.port, p.bind)).collect(),
                    remedy: plan.ports.iter().map(|p| plan.port_remedy(&p.name)).collect(),
                    check: check.clone(),
                    refusal: None,
                    last_pid: None,
                    attempts: 0,
                    id: plan.id.clone(),
                    reserve_mb: plan.vram_reserve_mb,
                    gpu: None,
                    placed: None,
                };
                // A sidecar has no "do not restart me" exit (the engine's 3): every exit but an on-demand
                // idle 0 is a failure, under backoff and the five-in-ten-minutes rule.
                let policy =
                    core::Policy { start_timeout: plan.start_timeout, no_retry_exit_codes: Vec::new(), ..core::Policy::default() };
                let mut sup = Supervisor::new(gate, probe, policy);
                let hold = if !plan.enabled {
                    Hold::Off
                } else if plan.start == StartMode::OnDemand {
                    Hold::Demand
                } else {
                    Hold::None
                };
                if hold != Hold::None {
                    sup.stop();
                }
                Member {
                    sampled_share_bytes: plan.share_bytes,
                    plan,
                    sup,
                    hold,
                    pid: None,
                    failures_seen: 0,
                    failures: VecDeque::new(),
                    over_share: 0,
                    memory: None,
                    detail: None,
                    note: None,
                    switch_refused: None,
                }
            })
            .collect();
        Fleet {
            members,
            memory_of: None,
            detail_of: None,
            detail_at: None,
            available: None,
            airgapped: None,
            airgap_flag: Arc::new(AtomicBool::new(false)),
            sampled_at: None,
            short_since: None,
            plenty_since: None,
            last_shed_change: None,
            told: Vec::new(),
            switch_of: None,
            budget: None,
        }
    }

    /// Reads the settings' switch of a sidecar again at each start or stop request for it.
    pub fn with_switch(mut self, switch_of: SwitchOf) -> Fleet {
        self.switch_of = Some(switch_of);
        self
    }

    /// The tier's sidecar budget (the policy's `budget_mb`) a sidecar switched on must fit, with the
    /// fleet as it runs; `None` keeps no budget (no descriptors: the handed-over processes alone).
    pub fn with_budget(mut self, tier: Tier, budget_mb: Option<u64>) -> Fleet {
        self.budget = budget_mb.map(|mb| (tier, mb));
        self
    }

    /// The status lines of the sidecars whose state changed since the last call (every line on
    /// the first): what the supervisor's log records. A countdown or a memory reading is no change.
    pub fn changes(&mut self, now: Instant) -> Vec<String> {
        let keys: Vec<String> =
            self.members.iter().map(|m| format!("{:?}/{}", std::mem::discriminant(&m.hold), m.sup.state().as_str())).collect();
        let lines = keys
            .iter()
            .enumerate()
            .filter(|(i, k)| self.told.get(*i) != Some(*k))
            .map(|(i, _)| status_line(&self.members[i], now, self.is_airgapped()))
            .collect();
        self.told = keys;
        lines
    }

    /// Reads each sidecar's memory (for the share) and the machine's available memory (for shedding).
    pub fn with_memory(mut self, memory_of: MemoryOf, available: Box<dyn FnMut() -> Option<u64> + Send>) -> Fleet {
        self.memory_of = Some(memory_of);
        self.available = Some(available);
        self
    }

    /// Grants the sidecars' GPU reserves against BUDGET_MB (the policy's `gpu_budget_mb` for the
    /// node's tier); `None` grants every one.
    pub fn with_gpu_budget(mut self, budget_mb: Option<u64>) -> Fleet {
        if let Some(budget_mb) = budget_mb {
            let ledger = Arc::new(Mutex::new(GpuLedger { budget_mb, held: BTreeMap::new() }));
            for m in &mut self.members {
                m.sup.engine().gpu = Some(ledger.clone());
            }
        }
        self
    }

    /// Asks each healthy sidecar for its detail every [`DETAIL_SAMPLE`].
    pub fn with_detail(mut self, detail_of: DetailOf) -> Fleet {
        self.detail_of = Some(detail_of);
        self
    }

    pub fn members(&self) -> &[Member] {
        &self.members
    }

    pub fn member(&self, id: &str) -> Option<&Member> {
        self.members.iter().find(|m| m.plan.id == id)
    }

    #[cfg(test)]
    fn member_mut(&mut self, id: &str) -> &mut Member {
        self.members.iter_mut().find(|m| m.plan.id == id).expect("a member")
    }

    /// The flag the processes read at each start for `RAGON_AIRGAPPED` (src/sidecar_run.rs).
    pub fn with_airgap_flag(mut self, flag: Arc<AtomicBool>) -> Fleet {
        self.airgap_flag = flag;
        self
    }

    /// The node's air-gap state, from the one reader (the launcher's hooks). A running sidecar that
    /// needs the network is restarted on a change, so it starts with the new `RAGON_AIRGAPPED` and
    /// answers "air-gapped" itself; the others are untouched (Q40). The restart is no failure.
    pub fn set_airgapped(&mut self, on: bool) {
        self.airgap_flag.store(on, Ordering::SeqCst);
        let changed = self.airgapped.is_some_and(|was| was != on);
        self.airgapped = Some(on);
        if !changed {
            return;
        }
        for m in self.members.iter_mut().filter(|m| m.plan.network == Network::Outbound && m.running()) {
            m.sup.stop();
            m.sup.resume();
            m.failures_seen = m.failures_total();
        }
    }

    fn is_airgapped(&self) -> bool {
        self.airgapped == Some(true)
    }

    /// A start request: a sidecar held for demand, a stop request, a crash loop or a shed starts
    /// again (the operator's call); one switched off in the settings does not, unless the settings,
    /// read again, now switch it on and it fits ([`Fleet::switch_on`]).
    pub fn request_start(&mut self, id: &str) -> Answer {
        let Some(i) = self.members.iter().position(|m| m.plan.id == id) else {
            return Answer::Refused(format!("no sidecar {id:?} on this node"));
        };
        // Decided before the on-demand rule below, so a refused switch stops no other sidecar.
        if self.members[i].hold == Hold::Off {
            let off = format!("{id} is switched off in the settings");
            match self.switch_of.as_ref().map(|read| read(id)) {
                None => return Answer::Refused(off),
                Some(Ok(false)) => {
                    // Switched back off: an earlier refused switch-on is no longer the reason.
                    self.members[i].switch_refused = None;
                    return Answer::Refused(off);
                }
                Some(Err(e)) => return Answer::Refused(format!("{off}; they could not be read again: {e}")),
                Some(Ok(true)) => {
                    if let Err(why) = self.switch_on(i) {
                        self.members[i].switch_refused = Some(why.clone());
                        return Answer::Refused(why);
                    }
                }
            }
        }
        // One on-demand sidecar at a time (the small tier's budget holds one): starting one stops
        // any other that runs or waits to (a port retry included), which then waits for its next
        // request as after an idle exit.
        if self.members[i].plan.start == StartMode::OnDemand && self.members[i].hold != Hold::Off {
            for (j, other) in self.members.iter_mut().enumerate() {
                if j != i && other.plan.start == StartMode::OnDemand && other.wants_to_run() {
                    other.hold_with(Hold::Demand);
                    other.failures_seen = other.failures_total();
                }
            }
        }
        let m = &mut self.members[i];
        match &m.hold {
            Hold::Off => Answer::Refused(format!("{id} is switched off in the settings")),
            Hold::PortTaken(why, _) => Answer::Refused(why.clone()),
            Hold::None if m.sup.state() == State::Refused => {
                m.release();
                Answer::Done
            }
            Hold::None => Answer::Done,
            _ => {
                m.failures.clear();
                m.note = None;
                m.release();
                Answer::Done
            }
        }
    }

    /// The settings switched member I on while the fleet held it off: it is switched on (held for
    /// its start request) when its ports are free of every sidecar switched on, whatever their order
    /// in the descriptors' folder, and its share fits the tier's budget with every sidecar switched
    /// on (running, waiting for demand, stopped, shed or handed over: each may run again without
    /// another check). Its plan is the one the fleet was built with: a port or share the settings
    /// also change is taken at the node's next start. Refused: it stays off and nothing else changes.
    fn switch_on(&mut self, i: usize) -> Result<(), String> {
        let me = &self.members[i];
        let on = |j: usize, o: &Member| j != i && o.hold != Hold::Off;
        for port in &me.plan.ports {
            let other = self.members.iter().enumerate().find(|(j, o)| on(*j, o) && o.plan.ports.iter().any(|q| q.port == port.port));
            if let Some((_, other)) = other {
                return Err(format!(
                    "{}: port {} is also {}'s; {} (a port setting is taken at the node's next start)",
                    me.plan.id,
                    port.port,
                    other.plan.id,
                    me.plan.port_remedy(&port.name)
                ));
            }
        }
        if let Some((tier, budget_mb)) = self.budget {
            let live: Vec<Plan> = self
                .members
                .iter()
                .enumerate()
                .filter(|(j, o)| *j == i || on(*j, o))
                .map(|(_, o)| Plan { enabled: true, ..o.plan.clone() })
                .collect();
            if sidecar::shares_at_once(&live) > budget_mb << 20 {
                return Err(sidecar::over_budget_line(&me.plan.id, me.plan.share_bytes >> 20, tier, budget_mb));
            }
        }
        let m = &mut self.members[i];
        m.plan.enabled = true;
        m.switch_refused = None;
        // Held as one waiting for its start request (its process is stopped while off).
        m.hold = Hold::Demand;
        Ok(())
    }

    /// A stop request: stopped until the next start request; held off when the settings, read
    /// again, now switch it off (a later start request starts it only once they say on).
    pub fn request_stop(&mut self, id: &str) -> Answer {
        let switched_off = self.switch_of.as_ref().is_some_and(|read| read(id) == Ok(false));
        match self.members.iter_mut().find(|m| m.plan.id == id) {
            Some(m) => {
                if switched_off {
                    m.plan.enabled = false;
                    m.switch_refused = None;
                    if m.hold != Hold::Off {
                        m.hold_with(Hold::Off);
                    }
                } else if m.hold != Hold::Off {
                    m.hold_with(Hold::Requested);
                }
                Answer::Done
            }
            None => Answer::Refused(format!("no sidecar {id:?} on this node")),
        }
    }

    /// Stops every sidecar (the supervisor is stopping).
    pub fn stop_all(&mut self) {
        // Every running one is asked first, so their grace periods run at once, not one by one.
        for m in self.members.iter_mut().filter(|m| m.running()) {
            m.sup.engine().ask_to_end();
        }
        for m in &mut self.members {
            m.sup.stop();
        }
    }

    /// Advances every sidecar to `now`; returns how long the caller may sleep.
    pub fn tick(&mut self, now: Instant) -> Duration {
        let mut wait = Duration::from_secs(2);
        for i in 0..self.members.len() {
            // The same admission as a request: an on-demand port retry does not start beside another
            // on-demand sidecar that runs; it waits for its next request instead.
            let m = &self.members[i];
            let retry_due = matches!(&m.hold, Hold::PortTaken(_, at) | Hold::Config(_, at) if now >= *at);
            if retry_due
                && m.plan.start == StartMode::OnDemand
                && self.members.iter().enumerate().any(|(j, o)| j != i && o.plan.start == StartMode::OnDemand && o.hold == Hold::None)
            {
                let m = &mut self.members[i];
                m.hold_with(Hold::Demand);
                m.failures_seen = m.failures_total();
            }
            wait = wait.min(Self::tick_member(&mut self.members[i], now));
        }
        if self.sampled_at.is_none_or(|t| now.saturating_duration_since(t) >= MEMORY_SAMPLE) {
            self.sampled_at = Some(now);
            self.sample_memory(now);
        }
        if self.detail_at.is_none_or(|t| now.saturating_duration_since(t) >= DETAIL_SAMPLE) {
            self.detail_at = Some(now);
            if let Some(detail_of) = &self.detail_of {
                // All asked at once, so one sample holds this loop for one answer's deadline at most.
                let answers: Vec<Option<String>> = std::thread::scope(|scope| {
                    let asks: Vec<_> = self
                        .members
                        .iter()
                        .map(|m| {
                            let healthy = m.hold == Hold::None && m.sup.state() == State::Healthy;
                            // Only the plan goes to the thread: the process handles stay here.
                            let plan = &m.plan;
                            healthy.then(|| scope.spawn(move || detail_of(plan)))
                        })
                        .collect();
                    asks.into_iter().map(|ask| ask.and_then(|h| h.join().ok().flatten())).collect()
                });
                for (m, detail) in self.members.iter_mut().zip(answers) {
                    m.detail = detail;
                }
            }
        }
        wait
    }

    fn tick_member(m: &mut Member, now: Instant) -> Duration {
        if let Hold::PortTaken(_, at) | Hold::Config(_, at) = &m.hold {
            if now < *at {
                return Duration::from_secs(2);
            }
            m.release();
        }
        if m.hold != Hold::None {
            return Duration::from_secs(2);
        }
        let wait = m.sup.tick(now);
        if let Some(why) = m.sup.engine().refusal.take() {
            // A refused start is not a crash: it never reached the process.
            m.hold_with(Hold::PortTaken(why, now + PORT_RECHECK));
            return wait;
        }
        let snap = m.sup.snapshot(now);
        m.pid = snap.engine_pid;
        if m.plan.start == StartMode::OnDemand && snap.state == State::Waiting && snap.last_exit == Some(EXIT_IDLE) {
            // Idle, on purpose: back to waiting for a request, and not a failure.
            m.hold_with(Hold::Demand);
            m.failures_seen = m.failures_total();
            return wait;
        }
        if snap.state == State::Waiting && snap.last_exit == Some(EXIT_CONFIG) {
            // Awaiting setup, on purpose: held and looked at again, and not a failure.
            let line = setup_text(&m.plan);
            m.hold_with(Hold::Config(line, now + CONFIG_RECHECK));
            m.failures_seen = m.failures_total();
            return wait;
        }
        let total = m.failures_total();
        for _ in m.failures_seen..total {
            m.failures.push_back(now);
        }
        m.failures_seen = m.failures_seen.max(total);
        while m.failures.front().is_some_and(|t| now.saturating_duration_since(*t) > CRASH_LOOP_WINDOW) {
            m.failures.pop_front();
        }
        if m.failures.len() >= CRASH_LOOP_FAILURES {
            let last = match (snap.last_error.as_deref(), snap.last_exit) {
                (Some(e), _) => e.to_string(),
                (None, Some(code)) => format!("exit {code}"),
                (None, None) => "no reason given".to_string(),
            };
            let minutes = CRASH_LOOP_WINDOW.as_secs() / 60;
            let why = format!("stopped after {CRASH_LOOP_FAILURES} failures in {minutes} min: {last}");
            m.hold_with(Hold::CrashLoop(why));
        }
        wait
    }

    fn sample_memory(&mut self, now: Instant) {
        if let Some(memory_of) = &self.memory_of {
            for m in &mut self.members {
                m.memory = m.pid.filter(|_| m.running()).and_then(|pid| memory_of(pid));
            }
            // CPU voice can borrow unused private memory from the tier budget. Keep the usual
            // share for a running peer whose memory could not be sampled.
            let charged = |m: &Member| m.memory.unwrap_or(m.plan.share_bytes);
            let total = self.members.iter().filter(|m| m.running()).map(charged).fold(0u64, u64::saturating_add);
            for m in &mut self.members {
                let mut share = m.plan.share_bytes;
                if let (Some(cpu), Some((_, budget)), Some(used)) = (m.plan.cpu_share_bytes, self.budget, m.memory) {
                    let headroom = (budget << 20).saturating_sub(total.saturating_sub(used));
                    let cpu = cpu.min(headroom);
                    if m.plan.id == "voice" && cpu > share && crate::sidecar_run::voice_on_cpu(&m.plan) {
                        share = cpu;
                    }
                }
                m.sampled_share_bytes = share;
                match m.memory {
                    Some(used) if used > share => {
                        m.over_share += 1;
                        if m.over_share >= OVER_SHARE_SAMPLES {
                            // Restarted on the next tick; the kill counts as a failure there.
                            m.note = Some(format!("restarted: over its memory share ({} of {})", mib(used), mib(share)));
                            m.over_share = 0;
                            m.sup.stop();
                            m.sup.resume();
                        }
                    }
                    _ => m.over_share = 0,
                }
            }
        }
        let Some(available) = self.available.as_mut().and_then(|read| read()) else { return };
        self.shed_step(now, available);
    }

    /// One step of the shed rule with the machine's available memory.
    pub fn shed_step(&mut self, now: Instant, available: u64) {
        let settled = self.last_shed_change.is_none_or(|t| now.saturating_duration_since(t) >= SHED_SETTLE);
        if available < SHED_BELOW_BYTES {
            self.plenty_since = None;
            let since = *self.short_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= SHED_HOLD && settled {
                let victim = self
                    .members
                    .iter_mut()
                    .filter(|m| m.hold == Hold::None && m.running())
                    .min_by_key(|m| m.plan.shed_rank);
                if let Some(m) = victim {
                    m.hold_with(Hold::Shed(format!("shed: memory short ({} available)", mib(available))));
                    self.last_shed_change = Some(now);
                }
            }
            return;
        }
        self.short_since = None;
        if available < UNSHED_ABOVE_BYTES {
            self.plenty_since = None;
            return;
        }
        let since = *self.plenty_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= UNSHED_HOLD && settled {
            let back = self.members.iter_mut().filter(|m| matches!(m.hold, Hold::Shed(_))).max_by_key(|m| m.plan.shed_rank);
            if let Some(m) = back {
                if m.plan.start == StartMode::OnDemand {
                    // Its session ended with the shed: it waits for the next request, so two
                    // on-demand sidecars never come back at once.
                    m.hold = Hold::Demand;
                } else {
                    m.release();
                }
                self.last_shed_change = Some(now);
            }
        }
    }

    /// The node-record entries of the running sidecars (interface page I1: a `lan` port's
    /// `advertise` key and its port), in descriptor order. Only a sidecar whose health check
    /// answered is advertised.
    pub fn advertised(&self) -> Vec<(String, u16)> {
        self.members
            .iter()
            .filter(|m| m.hold == Hold::None && m.sup.state() == State::Healthy)
            .flat_map(|m| m.plan.ports.iter().filter(|p| p.bind == Bind::Lan).filter_map(|p| Some((p.advertise.clone()?, p.port))))
            .collect()
    }

    /// One status line per sidecar, in the Linux node's form: `<Label> (<id>): <state>[, detail]`.
    pub fn status_lines(&self, now: Instant) -> Vec<String> {
        self.members.iter().map(|m| status_line(m, now, self.is_airgapped())).collect()
    }

    /// The state file's list (interface page I2; the Admin page's card fields `id`, `running`,
    /// `enabled`, `state`, `memoryBytes` among them), as JSON.
    pub fn state(&self, now: Instant) -> Value {
        Value::Array(self.members.iter().map(|m| card(m, now, self.is_airgapped())).collect())
    }
}

/// `412 MiB`, `1.5 GiB`.
pub fn mib(bytes: u64) -> String {
    let mib = bytes >> 20;
    if mib >= 1024 { format!("{:.1} GiB", bytes as f64 / f64::from(1u32 << 30)) } else { format!("{mib} MiB") }
}

/// How the `reason` of a card begins whose sidecar nobody set up yet ([`EXIT_CONFIG`]); `ragon pair` reads it.
pub const AWAITING_SETUP: &str = "awaiting setup: ";

/// What a sidecar held on [`EXIT_CONFIG`] shows: which setup it needs and that
/// nothing is wrong meanwhile (it is looked at again every minute, and at once on a start request).
fn setup_text(plan: &Plan) -> String {
    let id = plan.id.as_str();
    let next = match id {
        "bridge-signal" => "link Signal with `ragon signal setup`".to_string(),
        "bridge-matrix" => format!(
            "Matrix bridge configuration is missing at `{}`",
            plan.node_dir.join(id).join("matrix.json").display(),
        ),
        "bridge-telegram" => "set up Telegram with `ragon chat telegram setup`".to_string(),
        _ => "finish this service's setup".to_string(),
    };
    format!("{AWAITING_SETUP}{next}; not an error, checked again every minute (`ragon server sidecar start {id}` checks now)")
}

fn state_text(m: &Member, now: Instant) -> String {
    let snap = m.sup.snapshot(now);
    match &m.hold {
        Hold::Off => {
            return match &m.switch_refused {
                Some(why) => format!("off (switched on in the settings, not started: {why})"),
                None => "off (switched off in the settings)".into(),
            };
        }
        Hold::Demand => return "on demand: not running".into(),
        Hold::Requested => return "stopped (stop request)".into(),
        Hold::CrashLoop(why) => return format!("{why}; `ragon server sidecar start {}` tries again", m.plan.id),
        Hold::PortTaken(why, _) => return format!("refused: {why}"),
        Hold::Config(why, _) => return why.clone(),
        Hold::Shed(line) => return line.clone(),
        Hold::None => {}
    }
    match snap.state {
        State::Healthy => "running".into(),
        State::Starting => "starting".into(),
        State::Unhealthy => "not answering".into(),
        State::Waiting => {
            let last = match (snap.last_exit, snap.last_error.as_deref()) {
                (Some(code), _) => format!("exit {code}"),
                (None, Some(e)) => e.to_string(),
                (None, None) => "stopped".into(),
            };
            format!("restarting in {} s ({last})", snap.next_start_s.unwrap_or(0))
        }
        State::Refused => format!("refused: {}", snap.last_error.unwrap_or_default()),
        State::Stopped => "stopped".into(),
    }
}

fn status_line(m: &Member, now: Instant, airgapped: bool) -> String {
    let mut line = format!("{} ({}): {}", m.plan.label, m.plan.id, state_text(m, now));
    if m.running() {
        let ports: Vec<String> = m.plan.ports.iter().map(|p| p.port.to_string()).collect();
        if !ports.is_empty() {
            line.push_str(&format!(", port {}", ports.join(" and ")));
        }
        if let Some(used) = m.memory {
            line.push_str(&format!(", {} of {}", mib(used), mib(m.sampled_share_bytes)));
        }
        if let Some(note) = &m.note {
            line.push_str(&format!(", {note}"));
        }
        if let Some(detail) = m.detail.as_ref().filter(|_| m.sup.state() == State::Healthy) {
            line.push_str(&format!(", {detail}"));
        }
    }
    if airgapped && m.plan.network == Network::Outbound {
        line.push_str(", air-gapped: answers 'air-gapped'");
    }
    line
}

/// One sidecar in the state file: `{id, label, state, running, enabled, pid, port, ports, bind,
/// memoryBytes, airgapped, reason, line}`. `state` is the Admin card's `running` or `stopped`;
/// `running` is true once started (ragon web waits for the health check through `line`/`state`
/// being `running`, which [`status_line`] says only after the check answered).
fn card(m: &Member, now: Instant, airgapped: bool) -> Value {
    let running = m.running();
    let healthy = m.sup.state() == State::Healthy && m.hold == Hold::None;
    let reason = match (&m.hold, running) {
        (Hold::None, true) => None,
        _ => Some(state_text(m, now)),
    };
    let first = m.plan.ports.first();
    let num = |n: u64| Value::num(n as f64);
    Value::Object(vec![
        ("id".into(), Value::str(m.plan.id.clone())),
        ("label".into(), Value::str(m.plan.label.clone())),
        ("state".into(), Value::str(if healthy { "running" } else { "stopped" })),
        ("running".into(), Value::Bool(running)),
        ("enabled".into(), Value::Bool(m.hold != Hold::Off)),
        ("pid".into(), m.pid.filter(|_| running).map(|p| num(u64::from(p))).unwrap_or(Value::Null)),
        ("port".into(), first.map(|p| num(u64::from(p.port))).unwrap_or(Value::Null)),
        ("ports".into(), Value::Object(m.plan.ports.iter().map(|p| (p.name.clone(), num(u64::from(p.port)))).collect())),
        (
            "bind".into(),
            Value::str(match first.map(|p| p.bind) {
                Some(Bind::Lan) => "lan",
                _ => "loopback",
            }),
        ),
        ("memoryBytes".into(), m.memory.filter(|_| running).map(num).unwrap_or(Value::Null)),
        (
            "gpu".into(),
            match m.sup.engine_ref().placed.filter(|_| running) {
                Some(true) => Value::str("granted"),
                Some(false) => Value::str("denied"),
                None => Value::Null,
            },
        ),
        ("airgapped".into(), Value::Bool(airgapped && m.plan.network == Network::Outbound)),
        ("reason".into(), Value::opt_str(reason)),
        ("line".into(), Value::str(status_line(m, now, airgapped))),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidecar::{Descriptor, Folders, Policy, Settings, Tier};
    use std::path::PathBuf;

    /// A process whose behaviour the test sets: `exit` makes the running one exit with a code.
    #[derive(Clone, Default)]
    struct Script(Arc<Mutex<ScriptState>>);

    #[derive(Default)]
    struct ScriptState {
        running: bool,
        exit_next: Option<i32>,
        starts: u32,
        healthy: bool,
        /// Each start waits for what it is handed (`WouldBlock`, with this reason).
        waits: Option<String>,
        /// Each start fails (the program cannot be spawned).
        start_fails: bool,
    }

    struct FakeEngine(Script);
    struct FakeProbe(Script);

    impl Engine for FakeEngine {
        fn start(&mut self) -> std::io::Result<u32> {
            let mut s = self.0.0.lock().unwrap();
            if let Some(why) = s.waits.clone() {
                return Err(std::io::Error::new(std::io::ErrorKind::WouldBlock, why));
            }
            if s.start_fails {
                return Err(std::io::Error::other("cannot spawn"));
            }
            s.starts += 1;
            s.running = true;
            Ok(1000 + s.starts)
        }
        fn try_wait(&mut self) -> std::io::Result<Option<i32>> {
            let mut s = self.0.0.lock().unwrap();
            match s.exit_next.take() {
                Some(code) => {
                    s.running = false;
                    Ok(Some(code))
                }
                None => Ok(None),
            }
        }
        fn kill(&mut self) -> std::io::Result<()> {
            self.0.0.lock().unwrap().running = false;
            Ok(())
        }
    }

    impl Probe for FakeProbe {
        fn healthy(&mut self) -> bool {
            let s = self.0.0.lock().unwrap();
            s.running && s.healthy
        }
    }

    const POLICY: &str = r#"{"budget_mb": {"64": 6144, "128": 8192}, "default": {"share_mb": 512, "shed_rank": 5},
        "sidecars": {"images": {"share_mb": 1024, "shed_rank": 1, "start": {"64": "on_demand"}},
                     "voice": {"share_mb": 1024, "shed_rank": 2, "start": {"64": "on_demand"}},
                     "searxng": {"share_mb": 1024, "shed_rank": 4}}}"#;

    fn plan(id: &str, port: u16, tier: Tier, settings: &str) -> Plan {
        let text = format!(
            r#"{{"schema": 1, "id": "{id}", "label": "L-{id}", "program": "x", "network": "{}",
               "ports": [{{"name": "http", "port": {port}}}], "health": {{"kind": "http", "port": "http"}}}}"#,
            if id == "searxng" { "outbound" } else { "local" }
        );
        let folders = Folders { install: PathBuf::from("/i"), data_root: PathBuf::from("/d"), state: PathBuf::from("/d/node") };
        Descriptor::parse(&text, id)
            .unwrap()
            .plan(&Policy::parse(POLICY, "p").unwrap(), &Settings::parse(settings, "s").unwrap(), tier, &folders)
            .unwrap()
    }

    fn fleet(plans: Vec<Plan>, scripts: &[Script], taken: Arc<Mutex<Vec<u16>>>) -> Fleet {
        let mut i = 0;
        let check: PortCheck = Arc::new(move |port, _| {
            taken.lock().unwrap().contains(&port).then(|| PortOwner { pid: Some(4242), program: Some("other.exe".into()) })
        });
        Fleet::new(
            plans,
            |_| {
                let s = scripts[i].clone();
                i += 1;
                (Box::new(FakeEngine(s.clone())), Box::new(FakeProbe(s)))
            },
            check,
        )
    }

    fn healthy_script() -> Script {
        let s = Script::default();
        s.0.lock().unwrap().healthy = true;
        s
    }

    #[test]
    fn exit_3_is_an_ordinary_failure_for_a_sidecar_and_is_restarted() {
        let s = healthy_script();
        let mut f = fleet(vec![plan("images", 8768, Tier::Large, "")], std::slice::from_ref(&s), Arc::default());
        let mut now = Instant::now();
        f.tick(now);
        now += Duration::from_secs(1);
        f.tick(now);
        assert_eq!(f.member("images").unwrap().state(), State::Healthy);
        s.0.lock().unwrap().exit_next = Some(crate::core::EXIT_REFUSED);
        now += Duration::from_secs(2);
        f.tick(now);
        let m = f.member("images").unwrap();
        assert_eq!(m.state(), State::Waiting, "backoff, not refused");
        assert!(f.status_lines(now)[0].contains("restarting in"), "{}", f.status_lines(now)[0]);
        now += Duration::from_secs(2);
        f.tick(now);
        assert_eq!(s.0.lock().unwrap().starts, 2);
    }

    #[test]
    fn five_failures_in_ten_minutes_stop_one_sidecar_and_leave_the_other_running() {
        let (bad, good) = (healthy_script(), healthy_script());
        let mut f = fleet(
            vec![plan("images", 8768, Tier::Large, ""), plan("searxng", 8888, Tier::Large, "")],
            &[bad.clone(), good.clone()],
            Arc::default(),
        );
        let t0 = Instant::now();
        let mut now = t0;
        // Each failure two minutes apart would reset the backoff; the window still counts them.
        for _ in 0..5 {
            f.tick(now);
            now += Duration::from_secs(1);
            f.tick(now);
            assert_eq!(f.member("images").unwrap().state(), State::Healthy);
            bad.0.lock().unwrap().exit_next = Some(1);
            now += Duration::from_secs(110);
            f.tick(now);
            now += Duration::from_secs(10);
        }
        let images = f.member("images").unwrap();
        assert!(matches!(images.hold(), Hold::CrashLoop(_)), "{:?}", images.hold());
        assert!(!images.running());
        let lines = f.status_lines(now);
        assert!(lines[0].starts_with("L-images (images): stopped after 5 failures in 10 min: exit 1;"), "{}", lines[0]);
        assert!(lines[0].ends_with("`ragon server sidecar start images` tries again"));
        assert!(f.member("searxng").unwrap().running());
        // A start request clears it.
        assert_eq!(f.request_start("images"), Answer::Done);
        f.tick(now);
        assert!(f.member("images").unwrap().running());
    }

    #[test]
    fn exit_78_is_a_configuration_hold_not_a_failure_and_other_codes_still_crash() {
        let s = healthy_script();
        let mut f = fleet(vec![plan("matrix", 8448, Tier::Large, "")], std::slice::from_ref(&s), Arc::default());
        let mut now = Instant::now();
        f.tick(now);
        for _ in 0..8 {
            s.0.lock().unwrap().exit_next = Some(EXIT_CONFIG);
            now += Duration::from_secs(1);
            f.tick(now);
            assert!(matches!(f.member("matrix").unwrap().hold(), Hold::Config(..)));
            let line = &f.status_lines(now)[0];
            assert!(line.contains("awaiting setup") && !line.contains("exit 78"), "{line}");
            assert!(f.member("matrix").unwrap().failures.is_empty());
            // Not started again before the recheck; started again after it (or on a start request).
            let starts = s.0.lock().unwrap().starts;
            now += Duration::from_secs(5);
            f.tick(now);
            assert_eq!(s.0.lock().unwrap().starts, starts);
            now += CONFIG_RECHECK;
            f.tick(now);
            assert!(f.member("matrix").unwrap().running());
        }
        assert_eq!(f.member("matrix").unwrap().hold(), &Hold::None);
        s.0.lock().unwrap().exit_next = Some(EXIT_CONFIG);
        now += Duration::from_secs(1);
        f.tick(now);
        assert_eq!(f.request_start("matrix"), Answer::Done);
        f.tick(now);
        assert!(f.member("matrix").unwrap().running());
    }

    #[test]
    fn a_held_bridge_names_the_next_step_in_plain_words() {
        for (id, step) in [
            ("bridge-signal", "`ragon signal setup`"),
            ("bridge-telegram", "`ragon chat telegram setup`"),
            ("voice", "finish this service's setup"),
        ] {
            let line = setup_text(&plan(id, 8448, Tier::Large, ""));
            assert!(line.starts_with("awaiting setup: ") && line.contains(step), "{line}");
            assert!(line.contains("not an error") && !line.contains("exit") && !line.contains("crash"), "{line}");
        }
    }

    #[test]
    fn a_held_matrix_bridge_names_its_own_config_path() {
        let folders = Folders { install: "/install".into(), data_root: "/data".into(), state: "/state".into() };
        let matrix = Descriptor::parse(include_str!("../sidecars/bridge-matrix.json"), "bridge-matrix")
            .unwrap()
            .plan(&Policy::parse(POLICY, "p").unwrap(), &Settings::parse("", "s").unwrap(), Tier::Large, &folders)
            .unwrap();
        let data = folders.data("bridge-matrix");
        assert!(matrix.args.contains(&data.display().to_string()));
        let config = data.join("matrix.json");
        let line = setup_text(&matrix);
        assert!(line.contains(&format!("Matrix bridge configuration is missing at `{}`", config.display())));
        assert!(line.contains("`ragon server sidecar start bridge-matrix` checks now"));
    }

    #[test]
    fn any_other_non_zero_exit_is_still_a_crash_and_stops_after_five() {
        let s = healthy_script();
        let mut f = fleet(vec![plan("matrix", 8448, Tier::Large, "")], std::slice::from_ref(&s), Arc::default());
        let mut now = Instant::now();
        for _ in 0..8 {
            f.tick(now);
            s.0.lock().unwrap().exit_next = Some(EXIT_CONFIG + 1);
            now += Duration::from_secs(1);
            f.tick(now);
            now += Duration::from_secs(40);
        }
        assert!(matches!(f.member("matrix").unwrap().hold(), Hold::CrashLoop(_)));
    }

    #[test]
    fn failures_spread_over_more_than_ten_minutes_do_not_stop_it() {
        let bad = healthy_script();
        let mut f = fleet(vec![plan("images", 8768, Tier::Large, "")], std::slice::from_ref(&bad), Arc::default());
        let mut now = Instant::now();
        for _ in 0..8 {
            f.tick(now);
            now += Duration::from_secs(1);
            f.tick(now);
            bad.0.lock().unwrap().exit_next = Some(1);
            now += Duration::from_secs(150);
            f.tick(now);
            now += Duration::from_secs(60);
        }
        assert_eq!(f.member("images").unwrap().hold(), &Hold::None);
    }

    #[test]
    fn a_taken_port_is_refused_by_name_with_the_setting_and_starts_once_free() {
        let s = healthy_script();
        let taken: Arc<Mutex<Vec<u16>>> = Arc::new(Mutex::new(vec![8888]));
        let mut f = fleet(vec![plan("searxng", 8888, Tier::Large, "")], std::slice::from_ref(&s), taken.clone());
        let now = Instant::now();
        f.tick(now);
        let line = &f.status_lines(now)[0];
        assert_eq!(
            line,
            "L-searxng (searxng): refused: port 8888 is taken by other.exe (pid 4242); \
             set sidecars.json: \"searxng\".ports.\"http\" to another port"
        );
        assert_eq!(s.0.lock().unwrap().starts, 0, "never started on another port");
        taken.lock().unwrap().clear();
        f.tick(now + PORT_RECHECK);
        assert!(f.member("searxng").unwrap().running());
        assert_eq!(f.member("searxng").unwrap().failures.len(), 0, "a refusal is not a crash");
    }

    /// A start that waits for its LAN browse (a Public network) is held with the reason and looked
    /// at again, as a taken port is: never a crash, so five of them never stop the sidecar.
    #[test]
    fn a_start_that_waits_for_its_browse_is_held_and_tried_again_never_a_crash() {
        let s = healthy_script();
        s.0.lock().unwrap().waits = Some("no _ragon-forge._tcp browse to hand over: a connected network is marked Public".into());
        let mut f = fleet(vec![plan("images", 8768, Tier::Large, "")], std::slice::from_ref(&s), Arc::default());
        let mut now = Instant::now();
        for _ in 0..CRASH_LOOP_FAILURES + 2 {
            f.tick(now);
            assert_eq!(f.status_lines(now)[0], "L-images (images): refused: no _ragon-forge._tcp browse to hand over: a connected network is marked Public");
            now += PORT_RECHECK;
        }
        assert_eq!((s.0.lock().unwrap().starts, f.member("images").unwrap().failures.len()), (0, 0));
        s.0.lock().unwrap().waits = None;
        f.tick(now);
        assert!(f.member("images").unwrap().running());
        assert_eq!(f.member("images").unwrap().failures.len(), 0);
    }

    #[test]
    fn a_setting_moves_the_port() {
        let s = healthy_script();
        let taken: Arc<Mutex<Vec<u16>>> = Arc::new(Mutex::new(vec![8888]));
        let mut f = fleet(vec![plan("searxng", 8888, Tier::Large, r#"{"searxng": {"ports": {"http": 8890}}}"#)], &[s], taken);
        f.tick(Instant::now());
        assert!(f.member("searxng").unwrap().running());
    }

    #[test]
    fn on_the_small_tier_an_on_demand_sidecar_waits_for_a_request_and_an_idle_exit_is_no_failure() {
        let s = healthy_script();
        let mut f = fleet(vec![plan("images", 8768, Tier::Small, "")], std::slice::from_ref(&s), Arc::default());
        let mut now = Instant::now();
        f.tick(now);
        assert_eq!(f.status_lines(now)[0], "L-images (images): on demand: not running");
        assert_eq!(f.request_start("images"), Answer::Done);
        for _ in 0..6 {
            f.tick(now);
            assert!(f.member("images").unwrap().running());
            s.0.lock().unwrap().exit_next = Some(EXIT_IDLE);
            now += Duration::from_secs(1);
            f.tick(now);
            assert_eq!(f.member("images").unwrap().hold(), &Hold::Demand);
            f.request_start("images");
        }
        assert!(f.member("images").unwrap().failures.is_empty());
    }

    /// A start that fails is no exit: the exit code of the run before it must not be read again as
    /// "awaiting setup" or "idle", which would hide the failed start and never count it.
    #[test]
    fn a_failed_start_after_exit_78_is_a_failure_not_awaiting_setup() {
        let s = healthy_script();
        let mut f = fleet(vec![plan("matrix", 8448, Tier::Large, "")], std::slice::from_ref(&s), Arc::default());
        let mut now = Instant::now();
        f.tick(now);
        s.0.lock().unwrap().exit_next = Some(EXIT_CONFIG);
        now += Duration::from_secs(1);
        f.tick(now);
        assert!(matches!(f.member("matrix").unwrap().hold(), Hold::Config(..)));
        s.0.lock().unwrap().start_fails = true;
        now += CONFIG_RECHECK;
        f.tick(now);
        let m = f.member("matrix").unwrap();
        assert_eq!(m.hold(), &Hold::None, "a start that failed is not an exit 78");
        assert_eq!(m.failures.len(), 1);
        assert!(f.status_lines(now)[0].contains("restarting in"), "{}", f.status_lines(now)[0]);
    }

    #[test]
    fn a_failed_start_after_an_idle_exit_is_a_failure_not_an_idle_stop() {
        let s = healthy_script();
        let mut f = fleet(vec![plan("images", 8768, Tier::Small, "")], std::slice::from_ref(&s), Arc::default());
        let mut now = Instant::now();
        f.tick(now);
        assert_eq!(f.request_start("images"), Answer::Done);
        f.tick(now);
        s.0.lock().unwrap().exit_next = Some(EXIT_IDLE);
        now += Duration::from_secs(1);
        f.tick(now);
        assert_eq!(f.member("images").unwrap().hold(), &Hold::Demand);
        s.0.lock().unwrap().start_fails = true;
        assert_eq!(f.request_start("images"), Answer::Done);
        now += Duration::from_secs(1);
        f.tick(now);
        let m = f.member("images").unwrap();
        assert_eq!(m.hold(), &Hold::None, "the request's start failed: it is not an idle stop");
        assert_eq!(m.failures.len(), 1);
        assert!(f.status_lines(now)[0].contains("restarting in"), "{}", f.status_lines(now)[0]);
    }

    #[test]
    fn on_the_small_tier_one_on_demand_sidecar_runs_at_a_time_and_a_shed_one_waits_for_a_request() {
        let (images, voice) = (healthy_script(), healthy_script());
        let mut f = fleet(vec![plan("images", 8768, Tier::Small, ""), plan("voice", 8100, Tier::Small, "")], &[images.clone(), voice.clone()], Arc::default());
        let mut now = Instant::now();
        f.tick(now);
        assert_eq!(f.request_start("images"), Answer::Done);
        f.tick(now);
        assert!(f.member("images").unwrap().running());
        // Voice asked for: images stops (not a failure) and waits for its next request.
        assert_eq!(f.request_start("voice"), Answer::Done);
        f.tick(now);
        assert!(f.member("voice").unwrap().running());
        assert_eq!(f.member("images").unwrap().hold(), &Hold::Demand);
        assert!(f.member("images").unwrap().failures.is_empty());
        // Voice is shed; when memory is plenty again it does not come back on its own.
        f.shed_step(now, 0);
        now += SHED_HOLD;
        f.shed_step(now, 0);
        assert!(matches!(f.member("voice").unwrap().hold(), Hold::Shed(_)));
        now += SHED_SETTLE;
        f.shed_step(now, u64::MAX);
        now += UNSHED_HOLD;
        f.shed_step(now, u64::MAX);
        f.tick(now);
        assert_eq!(f.member("voice").unwrap().hold(), &Hold::Demand);
        assert!(!f.member("voice").unwrap().running() && !f.member("images").unwrap().running());
    }

    /// W16 (12-18): images verified, then yielded to voice, which died of an access violation
    /// (0xC0000005) during its first request. Voice is restarted after 1 s, the crash shows in its
    /// line, and images keeps waiting for its next request.
    #[test]
    fn an_access_violation_during_an_on_demand_switch_restarts_that_sidecar_after_one_second() {
        const ACCESS_VIOLATION: i32 = 0xC000_0005_u32 as i32;
        let (images, voice) = (healthy_script(), healthy_script());
        let mut f = fleet(vec![plan("images", 8768, Tier::Small, ""), plan("voice", 8100, Tier::Small, "")], &[images.clone(), voice.clone()], Arc::default());
        let mut now = Instant::now();
        f.tick(now);
        f.request_start("images");
        f.tick(now);
        now += Duration::from_secs(1);
        f.tick(now);
        assert_eq!(f.member("images").unwrap().state(), State::Healthy);
        f.request_start("voice");
        f.tick(now);
        now += Duration::from_secs(1);
        f.tick(now);
        assert_eq!(f.member("voice").unwrap().state(), State::Healthy);
        let _ = f.changes(now);
        voice.0.lock().unwrap().exit_next = Some(ACCESS_VIOLATION);
        now += Duration::from_secs(2);
        f.tick(now);
        assert_eq!(f.changes(now), vec!["L-voice (voice): restarting in 1 s (exit -1073741819)".to_string()]);
        let _ = (f.state(now), f.status_lines(now), f.advertised());
        now += Duration::from_secs(1);
        f.tick(now);
        assert!(f.member("voice").unwrap().running(), "{:?}", f.status_lines(now));
        assert_eq!(voice.0.lock().unwrap().starts, 2);
        assert_eq!(f.member("images").unwrap().hold(), &Hold::Demand);
        assert_eq!(images.0.lock().unwrap().starts, 1);
    }

    #[test]
    fn on_the_small_tier_a_port_retry_never_starts_a_second_on_demand_sidecar() {
        let (images, voice) = (healthy_script(), healthy_script());
        let taken: Arc<Mutex<Vec<u16>>> = Arc::new(Mutex::new(vec![8100]));
        let plans = vec![plan("images", 8768, Tier::Small, ""), plan("voice", 8100, Tier::Small, "")];
        let mut f = fleet(plans, &[images.clone(), voice.clone()], taken.clone());
        let now = Instant::now();
        f.tick(now);
        // Voice asked for while its port is taken: refused, with a retry pending.
        f.request_start("voice");
        f.tick(now);
        assert!(matches!(f.member("voice").unwrap().hold(), Hold::PortTaken(..)));
        // Images asked for: the waiting voice is withdrawn as a running one would be.
        assert_eq!(f.request_start("images"), Answer::Done);
        f.tick(now);
        assert!(f.member("images").unwrap().running());
        assert_eq!(f.member("voice").unwrap().hold(), &Hold::Demand);
        // The port frees and the retry time passes: voice stays down, images runs alone.
        taken.lock().unwrap().clear();
        f.tick(now + PORT_RECHECK);
        assert!(f.member("images").unwrap().running());
        assert!(!f.member("voice").unwrap().running());
        assert_eq!(voice.0.lock().unwrap().starts, 0);
        // A retry that comes due beside a running on-demand sidecar yields the same way.
        f.member_mut("voice").hold_with(Hold::PortTaken("port 8100 is taken".into(), now));
        f.tick(now + PORT_RECHECK * 2);
        assert_eq!(f.member("voice").unwrap().hold(), &Hold::Demand);
        assert!(f.member("images").unwrap().running() && voice.0.lock().unwrap().starts == 0);
    }

    /// The settings' switch per id, as `ragon node remote setup` and `remove` leave it.
    fn switches(on: &[(&str, bool)]) -> (Arc<Mutex<BTreeMap<String, bool>>>, SwitchOf) {
        let map = Arc::new(Mutex::new(on.iter().map(|(id, b)| (id.to_string(), *b)).collect::<BTreeMap<_, _>>()));
        let read = map.clone();
        (map, Arc::new(move |id: &str| read.lock().unwrap().get(id).copied().ok_or_else(|| format!("no switch for {id}"))))
    }

    fn handed(id: &str, tier: Tier) -> Plan {
        let folders = Folders { install: PathBuf::new(), data_root: PathBuf::from("/d/node"), state: PathBuf::from("/d/node") };
        crate::sidecar::Descriptor::process(id, &["ragon".into(), id.into()])
            .unwrap()
            .plan(&Policy::parse(POLICY, "p").unwrap(), &Settings::default(), tier, &folders)
            .unwrap()
    }

    #[test]
    fn a_start_request_reads_the_switch_again_and_starts_a_sidecar_the_settings_now_switch_on() {
        let (map, read) = switches(&[("images", false)]);
        let off = plan("images", 8768, Tier::Large, r#"{"images": {"enabled": false}}"#);
        let mut f = fleet(vec![off], &[healthy_script()], Arc::default()).with_switch(read);
        let now = Instant::now();
        f.tick(now);
        assert_eq!(f.request_start("images"), Answer::Refused("images is switched off in the settings".into()));
        map.lock().unwrap().insert("images".into(), true);
        assert_eq!(f.request_start("images"), Answer::Done);
        f.tick(now);
        f.tick(now + Duration::from_secs(1));
        assert!(f.status_lines(now)[0].starts_with("L-images (images): running"), "{:?}", f.status_lines(now));
        assert!(f.member("images").unwrap().plan.enabled);
        assert_eq!(f.state(now).as_array().and_then(|a| a[0].get("enabled").cloned()), Some(Value::Bool(true)));
    }

    #[test]
    fn an_unreadable_switch_keeps_the_sidecar_off_and_says_why() {
        let (_, read) = switches(&[]);
        let off = plan("images", 8768, Tier::Large, r#"{"images": {"enabled": false}}"#);
        let mut f = fleet(vec![off], &[healthy_script()], Arc::default()).with_switch(read);
        assert_eq!(
            f.request_start("images"),
            Answer::Refused("images is switched off in the settings; they could not be read again: no switch for images".into())
        );
        assert_eq!(f.member("images").unwrap().hold(), &Hold::Off);
    }

    #[test]
    fn a_stop_request_for_a_sidecar_the_settings_switch_off_holds_it_off_across_start_requests() {
        let (map, read) = switches(&[("images", true)]);
        let mut f = fleet(vec![plan("images", 8768, Tier::Large, "")], &[healthy_script()], Arc::default()).with_switch(read);
        let now = Instant::now();
        f.tick(now);
        f.tick(now + Duration::from_secs(1));
        assert!(f.member("images").unwrap().running());
        // Switched on still: an ordinary stop request, which the next start request undoes.
        assert_eq!(f.request_stop("images"), Answer::Done);
        assert_eq!(f.member("images").unwrap().hold(), &Hold::Requested);
        assert_eq!(f.request_start("images"), Answer::Done);
        f.tick(now + Duration::from_secs(2));
        assert!(f.member("images").unwrap().running());
        map.lock().unwrap().insert("images".into(), false);
        assert_eq!(f.request_stop("images"), Answer::Done);
        let m = f.member("images").unwrap();
        assert!(m.hold() == &Hold::Off && !m.running() && !m.plan.enabled, "{:?}", m.hold());
        for later in 3..6 {
            assert_eq!(f.request_start("images"), Answer::Refused("images is switched off in the settings".into()));
            f.tick(now + Duration::from_secs(later));
            assert_eq!(f.status_lines(now)[0], "L-images (images): off (switched off in the settings)");
        }
        map.lock().unwrap().insert("images".into(), true);
        assert_eq!(f.request_start("images"), Answer::Done);
        f.tick(now + Duration::from_secs(10));
        assert!(f.member("images").unwrap().running());
    }

    #[test]
    fn a_switch_on_is_refused_with_the_budget_line_when_the_live_fleet_has_no_room() {
        // 64 GB: searxng always (1024), night handed over (512), images on demand (1024, rank 1):
        // 2560 MB at once. A fresh plan of the settings would drop images (the lowest rank) to make
        // room; the live fleet keeps it, so the 512 MB of "remote" do not fit 2560.
        let (map, read) = switches(&[("remote", true), ("searxng", true), ("images", true)]);
        let plans = vec![
            plan("images", 8768, Tier::Small, ""),
            plan("remote", 8770, Tier::Small, r#"{"remote": {"enabled": false}}"#),
            plan("searxng", 8769, Tier::Small, ""),
            handed("night", Tier::Small),
        ];
        let scripts: Vec<Script> = (0..4).map(|_| healthy_script()).collect();
        let mut f = fleet(plans, &scripts, Arc::default()).with_switch(read).with_budget(Tier::Small, Some(2560));
        let now = Instant::now();
        f.tick(now);
        // A stopped sidecar may start again without a check: it still counts.
        assert_eq!(f.request_stop("searxng"), Answer::Done);
        let why = "remote: not started: with its 512 MB share the sidecars would exceed the 64 GB tier's 2560 MB";
        assert_eq!(f.request_start("remote"), Answer::Refused(why.into()));
        assert_eq!(f.member("remote").unwrap().hold(), &Hold::Off);
        assert_eq!(f.member("images").unwrap().hold(), &Hold::Demand, "nothing else changes");
        assert_eq!(f.member("searxng").unwrap().hold(), &Hold::Requested);
        assert_eq!(f.member("night").unwrap().hold(), &Hold::None);
        let line = f.status_lines(now).into_iter().find(|l| l.contains("(remote)")).unwrap();
        assert_eq!(line, format!("L-remote (remote): off (switched on in the settings, not started: {why})"));
        // Room made by switching another one off: it fits.
        map.lock().unwrap().insert("searxng".into(), false);
        assert_eq!(f.request_stop("searxng"), Answer::Done);
        assert_eq!(f.request_start("remote"), Answer::Done);
        f.tick(now + Duration::from_secs(1));
        assert!(f.member("remote").unwrap().running());
        let line = f.status_lines(now).into_iter().find(|l| l.contains("(remote)")).unwrap();
        assert!(!line.contains("not started"), "{line}");
    }

    #[test]
    fn a_switch_on_checks_its_ports_against_every_sidecar_switched_on_whatever_their_order() {
        // "aaa" comes first in the descriptors' folder; "zzz" was switched on and holds the port.
        let (map, read) = switches(&[("aaa", true), ("zzz", true)]);
        let plans = vec![plan("aaa", 8768, Tier::Large, r#"{"aaa": {"enabled": false}}"#), plan("zzz", 8768, Tier::Large, "")];
        let mut f = fleet(plans, &[healthy_script(), healthy_script()], Arc::default()).with_switch(read);
        let now = Instant::now();
        f.tick(now);
        assert!(f.member("zzz").unwrap().running());
        let why = "aaa: port 8768 is also zzz's; set sidecars.json: \"aaa\".ports.\"http\" to another port (a port setting is taken at the node's next start)";
        assert_eq!(f.request_start("aaa"), Answer::Refused(why.into()));
        assert_eq!(f.member("aaa").unwrap().hold(), &Hold::Off);
        assert!(f.member("zzz").unwrap().running(), "the live one is left alone");
        let line = |f: &Fleet| f.status_lines(now).into_iter().find(|l| l.contains("(aaa)")).unwrap();
        assert_eq!(line(&f), format!("L-aaa (aaa): off (switched on in the settings, not started: {why})"));
        // Switched back off in the settings: the status says so again, not the old refusal.
        map.lock().unwrap().insert("aaa".into(), false);
        assert_eq!(f.request_start("aaa"), Answer::Refused("aaa is switched off in the settings".into()));
        assert_eq!(line(&f), "L-aaa (aaa): off (switched off in the settings)");
        map.lock().unwrap().insert("aaa".into(), true);
        // A stopped one still holds its port (it may start again); one switched off does not.
        assert_eq!(f.request_stop("zzz"), Answer::Done);
        assert_eq!(f.request_start("aaa"), Answer::Refused(why.into()));
        map.lock().unwrap().insert("zzz".into(), false);
        assert_eq!(f.request_stop("zzz"), Answer::Done);
        assert_eq!(f.request_start("aaa"), Answer::Done);
        f.tick(now + Duration::from_secs(1));
        assert!(f.member("aaa").unwrap().running());
    }

    #[test]
    fn switched_off_stays_off_and_a_start_request_says_why() {
        let mut f = fleet(vec![plan("images", 8768, Tier::Large, r#"{"images": {"enabled": false}}"#)], &[healthy_script()], Arc::default());
        let now = Instant::now();
        f.tick(now);
        assert_eq!(f.request_start("images"), Answer::Refused("images is switched off in the settings".into()));
        assert_eq!(f.status_lines(now)[0], "L-images (images): off (switched off in the settings)");
    }

    #[test]
    fn memory_short_sheds_lowest_rank_first_one_at_a_time_and_brings_them_back_highest_first() {
        let mut f = fleet(
            vec![plan("searxng", 8888, Tier::Large, ""), plan("images", 8768, Tier::Large, "")],
            &[healthy_script(), healthy_script()],
            Arc::default(),
        );
        let t = Instant::now();
        f.tick(t);
        let short = SHED_BELOW_BYTES - 1;
        f.shed_step(t, short);
        f.shed_step(t + SHED_HOLD, short);
        assert!(matches!(f.member("images").unwrap().hold(), Hold::Shed(_)));
        assert!(f.member("searxng").unwrap().running());
        f.shed_step(t + SHED_HOLD + Duration::from_secs(1), short);
        assert!(f.member("searxng").unwrap().running(), "one shed per settle");
        f.shed_step(t + SHED_HOLD + SHED_SETTLE, short);
        assert!(matches!(f.member("searxng").unwrap().hold(), Hold::Shed(_)));
        assert!(f.status_lines(t)[0].starts_with("L-searxng (searxng): shed: memory short ("));
        let t2 = t + Duration::from_secs(100);
        f.shed_step(t2, UNSHED_ABOVE_BYTES);
        f.shed_step(t2 + UNSHED_HOLD, UNSHED_ABOVE_BYTES);
        assert_eq!(f.member("searxng").unwrap().hold(), &Hold::None, "highest rank back first");
        assert!(matches!(f.member("images").unwrap().hold(), Hold::Shed(_)));
    }

    #[test]
    fn a_sidecar_over_its_share_is_restarted_and_that_counts_as_a_failure() {
        let s = healthy_script();
        let mut f = fleet(vec![plan("images", 8768, Tier::Large, "")], std::slice::from_ref(&s), Arc::default())
            .with_memory(Arc::new(|_| Some(2 << 30)), Box::new(|| None));
        let mut now = Instant::now();
        for _ in 0..OVER_SHARE_SAMPLES {
            f.tick(now);
            now += MEMORY_SAMPLE;
        }
        f.tick(now);
        assert_eq!(s.0.lock().unwrap().starts, 2);
        assert_eq!(f.member("images").unwrap().failures.len(), 1);
    }

    #[test]
    fn voice_memory_restart_uses_the_backend_and_tier_headroom() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::{TcpListener, TcpStream};

        let descriptor = Descriptor::parse(include_str!("../sidecars/voice.json"), "voice").unwrap();
        let policy = Policy::parse(include_str!("../sidecars/policy.json"), "policy").unwrap();
        let folders = Folders { install: "/i".into(), data_root: "/d".into(), state: "/d/node".into() };
        for tier in [Tier::Small, Tier::Large] {
            let budget = policy.budget_mb(tier);
            for (backend, used, other, restarts) in [
                ("cpu", 2204, 1317, false),
                ("cpu", 2560, 1317, false),
                ("cpu", 2561, 1317, true),
                ("vulkan", 1536, 1317, false),
                ("vulkan", 1537, 1317, true),
                ("cpu", 2204, budget - 2203, true),
            ] {
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let addr = listener.local_addr().unwrap();
                let server = std::thread::spawn(move || {
                    for stream in listener.incoming() {
                        let mut stream = stream.unwrap();
                        let mut request = BufReader::new(&stream);
                        let mut line = String::new();
                        if request.read_line(&mut line).unwrap() == 0 {
                            break;
                        }
                        assert!(line.starts_with("GET /health HTTP/"));
                        while line != "\r\n" {
                            line.clear();
                            assert_ne!(request.read_line(&mut line).unwrap(), 0);
                        }
                        let body = format!(r#"{{"status":"ok","backend":"{backend}"}}"#);
                        write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
                    }
                });
                let settings = Settings::parse(&format!(r#"{{"voice":{{"ports":{{"http":{}}}}}}}"#, addr.port()), "settings").unwrap();
                let voice = descriptor.plan(&policy, &settings, tier, &folders).unwrap();
                let voice_script = healthy_script();
                let other_script = healthy_script();
                other_script.0.lock().unwrap().starts = 10;
                let mut f = fleet(
                    vec![voice, plan("searxng", 8888, tier, "")],
                    &[voice_script.clone(), other_script],
                    Arc::default(),
                )
                .with_budget(tier, Some(budget))
                .with_memory(Arc::new(move |pid| Some(if pid < 1010 { used } else { other } << 20)), Box::new(|| None));
                if tier == Tier::Small {
                    assert_eq!(f.request_start("voice"), Answer::Done);
                }
                let now = Instant::now();
                for sample in 0..=OVER_SHARE_SAMPLES {
                    f.tick(now + sample * MEMORY_SAMPLE);
                }
                drop(TcpStream::connect(addr).unwrap());
                server.join().unwrap();
                assert_eq!(
                    voice_script.0.lock().unwrap().starts,
                    if restarts { 2 } else { 1 },
                    "{tier:?} tier, {backend}, {used} MiB voice memory, {other} MiB other memory"
                );
            }
        }
    }

    #[test]
    fn status_and_cards_show_ports_memory_and_the_air_gap() {
        let mut f = fleet(vec![plan("searxng", 8888, Tier::Large, "")], &[healthy_script()], Arc::default())
            .with_memory(Arc::new(|_| Some(412 << 20)), Box::new(|| None));
        let now = Instant::now();
        f.tick(now);
        f.tick(now + MEMORY_SAMPLE);
        f.set_airgapped(true);
        assert_eq!(
            f.status_lines(now)[0],
            "L-searxng (searxng): running, port 8888, 412 MiB of 1.0 GiB, air-gapped: answers 'air-gapped'"
        );
        let card = f.state(now).to_json();
        assert!(card.starts_with(r#"[{"id": "searxng", "label": "L-searxng", "state": "running", "running": true, "enabled": true, "pid": 1001, "port": 8888, "ports": {"http": 8888}, "bind": "loopback", "memoryBytes": 432013312, "gpu": null, "airgapped": true, "reason": null, "line": "L-searxng (searxng): running"#), "{card}");
    }

    #[test]
    fn a_healthy_sidecars_own_detail_ends_its_line_and_goes_when_it_stops() {
        let mut f = fleet(vec![plan("netbird", 8833, Tier::Large, "")], &[healthy_script()], Arc::default())
            .with_detail(Arc::new(|p: &Plan| Some(format!("overlay peer-address ({})", p.id))));
        let now = Instant::now();
        f.tick(now);
        f.tick(now + DETAIL_SAMPLE);
        assert_eq!(f.status_lines(now)[0], "L-netbird (netbird): running, port 8833, overlay peer-address (netbird)");
        assert_eq!(f.request_stop("netbird"), Answer::Done);
        assert_eq!(f.status_lines(now)[0], "L-netbird (netbird): stopped (stop request)");
    }

    #[test]
    fn a_change_of_the_air_gap_restarts_only_the_sidecars_that_need_the_network() {
        let (search, images) = (healthy_script(), healthy_script());
        let flag = Arc::new(AtomicBool::new(false));
        let mut f = fleet(
            vec![plan("searxng", 8888, Tier::Large, ""), plan("images", 8768, Tier::Large, "")],
            &[search.clone(), images.clone()],
            Arc::default(),
        )
        .with_airgap_flag(flag.clone());
        let now = Instant::now();
        f.set_airgapped(false);
        f.tick(now);
        f.set_airgapped(false);
        f.tick(now);
        assert_eq!((search.0.lock().unwrap().starts, images.0.lock().unwrap().starts), (1, 1));
        f.set_airgapped(true);
        assert!(flag.load(Ordering::SeqCst));
        f.tick(now);
        assert_eq!((search.0.lock().unwrap().starts, images.0.lock().unwrap().starts), (2, 1));
        assert!(f.member("searxng").unwrap().failures.is_empty(), "no failure");
    }

    #[test]
    fn the_gpu_ledger_grants_what_fits_and_takes_back_what_ended() {
        let mut ledger = GpuLedger { budget_mb: 2048, held: BTreeMap::new() };
        assert!(ledger.grant("voice", 1280));
        assert!(!ledger.grant("images", 1024), "1280 + 1024 is over 2048");
        assert!(ledger.grant("voice", 1280), "its own earlier grant is given back first");
        ledger.release("voice");
        assert!(ledger.grant("images", 1024) && ledger.grant("other", 1024));
        assert!(!ledger.grant("voice", 1));
    }
}
