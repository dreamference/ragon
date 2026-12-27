//! The primary's model-port round (FLEET_MONITORING §5.9, FQ12).

use crate::fleet_config::{fleet_enabled, node_health_enabled};
use crate::health_pull::HealthInventory;
use crate::host::{Host, ModelResponse, RealHost};
use crate::store::Store;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

const MODEL_INTERVAL: Duration = Duration::from_secs(60);
const RESOLVE_INTERVAL: u64 = 3600;
const MODEL_TIMEOUT: Duration = Duration::from_secs(3);
const CACHED_TIMEOUT: Duration = Duration::from_millis(2500);
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(10);
const ROUND_SLACK: Duration = Duration::from_secs(15);
pub const ROUND_BUDGET: Duration =
    Duration::from_secs(RESOLVE_TIMEOUT.as_secs() + ROUND_SLACK.as_secs());
const STORE_RETRY_INITIAL: Duration = Duration::from_secs(1);
const STORE_RETRY_MAX: Duration = Duration::from_secs(15);
const MAX_STORE_FAILURES: u32 = 6;
const PAIRING_RESOLVER: &str = "import json,sys; from dreamference.node.node_pairing import NodePairing; print(json.dumps(NodePairing.model_probe_addresses(sys.argv[1:])))";
/// Looks for each node on the network for 5 s, not for a minute: one that is off is asked next time.
const OLDER_PAIRINGS_CHECK: &str = "from dreamference.node.node_pairing import NodePairing; NodePairing.resolve_wait_s = 5; NodePairing.check_older_pairings()";
/// Room for `MAX_NODES` that all say nothing.
const OLDER_PAIRINGS_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const UNREACHABLE_AFTER: u8 = 3;
const MAX_NODES: usize = 50;
const PROBE_WORKERS: usize = 13;
const MAX_CHECKPOINT_BYTES: usize = 32 * 1024;
const MAX_PAIRING_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum ScanCompleteness {
    Complete,
    #[default]
    Unavailable,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WatchedPairings {
    completeness: ScanCompleteness,
    pub active: Vec<String>,
    pub retained: Vec<String>,
}

impl WatchedPairings {
    /// Whether the pairing folder could be read.
    pub fn complete(&self) -> bool {
        self.completeness == ScanCompleteness::Complete
    }
}

/// Read-only I/O for the paired nodes the primary watches.
pub trait FleetHost: Sync {
    fn resolve(&self, nodes: &[&str], timeout: Duration) -> BTreeMap<String, Vec<SocketAddr>>;
    fn now(&self) -> Duration;

    /// A response may be trusted only if this request authenticated its peer as this exact
    /// pairing (for example via TLS pinned through the pairing). Plain model HTTP is advisory.
    fn model_get(
        &self,
        node: &str,
        address: SocketAddr,
        path: &str,
        timeout: Duration,
    ) -> io::Result<ProbeReply>;
}

pub enum ProbeReply {
    Advisory(ModelResponse),
    Authenticated(crate::host::HttpResponse),
}

pub struct RealFleetHost<'a> {
    host: &'a RealHost,
    start: Instant,
    python: String,
}

impl<'a> RealFleetHost<'a> {
    pub fn new(host: &'a RealHost) -> Self {
        let home = host.home().unwrap_or_default();
        let python = host
            .env("RAGON_MONITOR_PYTHON")
            .unwrap_or_else(|| format!("{home}/.local/share/dreamference/venv/bin/python"));
        Self {
            host,
            start: Instant::now(),
            python,
        }
    }

    /// Take a fresh view each round so pairing changes and the fleet switch apply without a restart.
    pub fn watched_pairings(&self) -> Vec<String> {
        self.watched_inventory().active
    }

    pub fn watched_inventory(&self) -> WatchedPairings {
        if self.host.root != std::path::Path::new("/") {
            return WatchedPairings::default();
        }
        watched_inventory(self.host)
    }

    /// Has the pairings of an older release checked, as the cluster door does at its start (#1871). A
    /// primary that runs only the monitor has nobody else to start it.
    fn check_older_pairings(&self) {
        if !older_pairings(self.host) {
            return;
        }
        let args = ["-c", OLDER_PAIRINGS_CHECK];
        if let Err(error) =
            self.host
                .run_model_resolver(&self.python, &args, OLDER_PAIRINGS_TIMEOUT)
        {
            eprintln!("the check of older pairings did not end: {error}");
        }
    }

    /// Run separately from the local sampler, retrying transient store errors and returning persistent ones.
    pub fn run_db(&self, db: &std::path::Path) -> io::Result<()> {
        // First, and not beside the lookups: the service's memory has room for two Python programs, and
        // the health pull starts one too.
        self.check_older_pairings();
        let mut runner = FleetRunner::new();
        let clock = LookupClock::new(self.host, self.now());
        loop {
            let time = self.now();
            let inventory = self.watched_inventory();
            let wake = runner.step(time, &clock.stamp(time), &inventory, self, || {
                Store::open(db)
            })?;
            std::thread::sleep(wake.saturating_sub(self.now()));
        }
    }
}

#[cfg(test)]
fn watched_pairings(host: &dyn Host) -> Vec<String> {
    watched_inventory(host).active
}

fn watched_inventory(host: &dyn Host) -> WatchedPairings {
    let Some((config_dir, config)) = user_config(host) else {
        return WatchedPairings::default();
    };
    if !fleet_enabled(&config) {
        return WatchedPairings::default();
    }
    primary_pairings(host, &config_dir).unwrap_or_default()
}

/// The nodes the health pull asks: None when `[features] node_health` is off or this node is not
/// the primary.
pub(crate) fn health_inventory(host: &dyn Host) -> Option<HealthInventory> {
    let (config_dir, config) = user_config(host)?;
    if !node_health_enabled(&config) {
        return None;
    }
    Some(HealthInventory {
        pairings: primary_pairings(host, &config_dir)?,
        fleet: fleet_enabled(&config),
    })
}

/// The settings folder and the text of `config.toml` in it.
fn user_config(host: &dyn Host) -> Option<(String, String)> {
    let config_dir = format!("{}/.config/dreamference", host.home()?);
    let config = match host.read_file(&format!("{config_dir}/config.toml")) {
        Ok(config) => config,
        // No file is every setting at its default.
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(_) => return None,
    };
    Some((config_dir, config))
}

/// The pairings of a primary, or None on a node that has one or cannot tell.
fn primary_pairings(host: &dyn Host, config_dir: &str) -> Option<WatchedPairings> {
    match host.read_file(&format!("{config_dir}/node-advertise.json")) {
        Ok(advert) => {
            let advert = serde_json::from_str::<Value>(&advert).ok()?;
            if advert
                .get("primary")
                .and_then(Value::as_str)
                .is_some_and(|id| !id.is_empty())
            {
                return None;
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    let local = match host.read_file(&format!("{config_dir}/node-id")) {
        Ok(local) => local,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(_) => return None,
    };
    Some(scan_pairings(
        host,
        &format!("{config_dir}/nodes"),
        local.trim(),
    ))
}

/// Whether this machine is a primary with a paired node that `NodePairing.check_older_pairings` would
/// ask (`KeyAccounts.unchecked` in dreamference/node/key_accounts.py).
fn older_pairings(host: &dyn Host) -> bool {
    let Some(config_dir) = host.home().map(|home| format!("{home}/.config/dreamference")) else {
        return false;
    };
    let paired = primary_pairings(host, &config_dir).unwrap_or_default();
    paired.active.iter().any(|id| {
        host.read_regular_file(&format!("{config_dir}/nodes/{id}.json"), MAX_PAIRING_BYTES)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .is_some_and(|record| {
                record.get("membership").is_none()
                    && record["old_way"] != false
                    && record["checked_after_upgrade"] != true
            })
    })
}

fn scan_pairings(host: &dyn Host, dir: &str, local: &str) -> WatchedPairings {
    let Ok(files) = host.list_dir(dir) else {
        return WatchedPairings::default();
    };
    let mut inventory = WatchedPairings {
        completeness: ScanCompleteness::Complete,
        ..WatchedPairings::default()
    };
    for file in files {
        let Some(id) = file.strip_suffix(".json") else {
            continue;
        };
        if id == local
            || id.is_empty()
            || id.len() > 64
            || !id.as_bytes()[0].is_ascii_alphanumeric()
            || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            continue;
        }
        match host.read_regular_file(&format!("{dir}/{file}"), MAX_PAIRING_BYTES) {
            Ok(raw) => match serde_json::from_str::<Value>(&raw) {
                // The node did not answer through its key yet or gave it back, so it is no paired node
                // (`KeyAccounts.own_state` in dreamference/node/key_accounts.py) and nothing of it is watched.
                Ok(record) if ["unconfirmed", "unpair_confirmed", "wipe_confirmed"].iter().any(|key| record[*key] == true) => {}
                Ok(record)
                    if record.get("node").and_then(Value::as_str) == Some(id)
                        && record
                            .get("name")
                            .and_then(Value::as_str)
                            .is_some_and(|name| !name.is_empty()) =>
                {
                    inventory.active.push(id.to_owned());
                }
                _ => inventory.retained.push(id.to_owned()),
            },
            Err(_) => inventory.retained.push(id.to_owned()),
        }
    }
    inventory
}

impl FleetHost for RealFleetHost<'_> {
    fn resolve(&self, nodes: &[&str], timeout: Duration) -> BTreeMap<String, Vec<SocketAddr>> {
        let mut args = vec!["-c", PAIRING_RESOLVER];
        args.extend_from_slice(nodes);
        self.host
            .run_model_resolver(&self.python, &args, timeout)
            .ok()
            .filter(|result| result.success)
            .and_then(|result| serde_json::from_str(&result.stdout).ok())
            .unwrap_or_default()
    }

    fn now(&self) -> Duration {
        self.start.elapsed()
    }

    fn model_get(
        &self,
        node: &str,
        address: SocketAddr,
        path: &str,
        timeout: Duration,
    ) -> io::Result<ProbeReply> {
        if !matches!(path, "/v1/models" | "/metrics") {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let deadline = Instant::now() + timeout;
        #[cfg(target_os = "linux")]
        {
            // Reserve part of the same budget for legacy gates and unavailable pairings.
            let proof_deadline = deadline - timeout / 4;
            if let Ok(reply) =
                crate::paired_probe::get(self.host, node, address, path, proof_deadline)
            {
                return Ok(ProbeReply::Authenticated(reply));
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = node;
        self.host
            .model_get(address, path, crate::host::time_left(deadline)?)
            .map(ProbeReply::Advisory)
    }
}

/// Keep time across service restarts on the same boot, with a wall-clock fallback after reboot.
pub(crate) struct LookupClock {
    boot: String,
    uptime: u64,
    wall: u64,
    origin: Duration,
}

impl LookupClock {
    pub(crate) fn new(host: &RealHost, origin: Duration) -> Self {
        let boot = host
            .read_file("/proc/sys/kernel/random/boot_id")
            .unwrap_or_default();
        let uptime = host
            .read_file("/proc/uptime")
            .ok()
            .and_then(|text| text.split('.').next()?.parse().ok());
        Self {
            boot: uptime.map(|_| boot.trim().to_owned()).unwrap_or_default(),
            uptime: uptime.unwrap_or_default(),
            wall: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            origin,
        }
    }

    pub(crate) fn stamp(&self, elapsed: Duration) -> LookupStamp {
        let elapsed = elapsed.saturating_sub(self.origin);
        LookupStamp {
            boot: self.boot.clone(),
            uptime: self.uptime.saturating_add(elapsed.as_secs()),
            wall: self.wall.saturating_add(elapsed.as_secs()),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LookupStamp {
    boot: String,
    uptime: u64,
    wall: u64,
}

impl LookupStamp {
    pub(crate) fn allows_lookup(&self, last: &Self) -> bool {
        let elapsed = if !self.boot.is_empty() && self.boot == last.boot {
            self.uptime.saturating_sub(last.uptime)
        } else {
            self.wall.saturating_sub(last.wall)
        };
        elapsed >= RESOLVE_INTERVAL
    }
}

#[derive(Debug, PartialEq)]
pub struct ModelReading {
    pub id: String,
    pub context: u64,
    pub load: Option<f64>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
struct ReachCheckpoint {
    last_good: Option<SocketAddr>,
    last_answered: Option<SocketAddr>,
    #[serde(default)]
    candidates: [Option<SocketAddr>; 2],
    last_lookup: Option<LookupStamp>,
    #[serde(default)]
    failed_rounds: u8,
}

impl ReachCheckpoint {
    fn targets(&self) -> [Option<SocketAddr>; 2] {
        let mut targets = self.candidates;
        for fallback in [self.last_good, self.last_answered].into_iter().flatten() {
            if !targets.contains(&Some(fallback))
                && let Some(slot) = targets.iter_mut().find(|slot| slot.is_none())
            {
                *slot = Some(fallback);
            }
        }
        let preferred = self.last_good.or(self.last_answered);
        if targets[1].is_some() && targets[1] == preferred {
            targets.swap(0, 1);
        }
        targets
    }
}

/// The primary's current view of a paired node's model port.
#[derive(Debug, Default)]
pub struct NodeReach {
    saved: ReachCheckpoint,
    identity_unknown: bool,
    model: Option<ModelReading>,
}

impl NodeReach {
    pub fn last_good_address(&self) -> Option<SocketAddr> {
        self.saved.last_good
    }

    pub fn unreachable(&self) -> bool {
        self.saved.failed_rounds == UNREACHABLE_AFTER
    }

    pub fn failed_rounds(&self) -> u8 {
        self.saved.failed_rounds
    }

    pub fn identity_unknown(&self) -> bool {
        self.identity_unknown
    }

    pub fn model(&self) -> Option<&ModelReading> {
        self.model.as_ref()
    }

    fn record(&mut self, answer: Option<(SocketAddr, ModelAnswer)>) {
        self.identity_unknown = false;
        self.model = None;
        match answer {
            Some((address, ModelAnswer::Verified(model))) => {
                self.saved.last_good = Some(address);
                self.saved.last_answered = Some(address);
                self.saved.failed_rounds = 0;
                self.model = model;
            }
            Some((address, ModelAnswer::IdentityUnknown)) => {
                // A compatible legacy gate can guide the next probe. It provides no
                // authenticated recovery evidence and never replaces the last verified socket.
                self.saved.last_answered = Some(address);
                self.identity_unknown = true;
            }
            None => {
                self.saved.failed_rounds = self
                    .saved
                    .failed_rounds
                    .saturating_add(1)
                    .min(UNREACHABLE_AFTER)
            }
        }
    }
}

/// State for the watched pairings, keyed by stable node ID.
#[derive(Default)]
pub struct Fleet {
    next_round: Duration,
    nodes: BTreeMap<String, NodeReach>,
    checkpoint_dirty: bool,
}

impl Fleet {
    pub fn load(store: &Store) -> io::Result<Self> {
        let Some(snapshot) = store.load_fleet_reach(MAX_CHECKPOINT_BYTES as i64)? else {
            return Ok(Self::default());
        };
        let checkpoint: BTreeMap<String, ReachCheckpoint> = serde_json::from_str(&snapshot)?;
        if checkpoint.len() > MAX_NODES {
            return Err(io::Error::other(
                "too many entries in fleet reach checkpoint",
            ));
        }
        let nodes = checkpoint
            .into_iter()
            .map(|(id, saved)| {
                (
                    id,
                    NodeReach {
                        saved,
                        ..NodeReach::default()
                    },
                )
            })
            .collect();
        Ok(Self {
            nodes,
            ..Self::default()
        })
    }

    pub fn due(&self, now: Duration) -> bool {
        now >= self.next_round
    }

    pub fn tick(
        &mut self,
        now: Duration,
        lookup_time: &LookupStamp,
        paired: &[&str],
        host: &dyn FleetHost,
        store: &mut Store,
    ) -> io::Result<()> {
        let inventory = WatchedPairings {
            completeness: ScanCompleteness::Complete,
            active: paired.iter().map(|node| (*node).to_owned()).collect(),
            retained: Vec::new(),
        };
        self.tick_inventory(now, lookup_time, &inventory, host, store)
    }

    pub fn tick_inventory(
        &mut self,
        now: Duration,
        lookup_time: &LookupStamp,
        inventory: &WatchedPairings,
        host: &dyn FleetHost,
        store: &mut Store,
    ) -> io::Result<()> {
        if !self.due(now) {
            return Ok(());
        }
        let round_deadline = now.saturating_add(ROUND_BUDGET);
        self.next_round = now.saturating_add(MODEL_INTERVAL);
        // Keep the checkpoint while fleet monitoring is disabled or pairing files are unavailable.
        if inventory.completeness == ScanCompleteness::Unavailable {
            return Ok(());
        }
        let before = self.checkpoint();
        let retained_set: BTreeSet<&str> = inventory
            .retained
            .iter()
            .map(String::as_str)
            .filter(|node| self.nodes.contains_key(*node))
            .collect();
        let active_all: BTreeSet<&str> = inventory
            .active
            .iter()
            .map(String::as_str)
            .filter(|node| !retained_set.contains(node))
            .collect();
        let mut allowed: BTreeSet<&str> = retained_set.iter().copied().take(MAX_NODES).collect();
        for &node in &active_all {
            if allowed.len() >= MAX_NODES {
                break;
            }
            allowed.insert(node);
        }
        let active: Vec<&str> = active_all
            .into_iter()
            .filter(|node| allowed.contains(node))
            .collect();
        self.nodes
            .retain(|node, _| allowed.contains(node.as_str()));
        for &node in &active {
            self.nodes.entry(node.to_owned()).or_default();
        }
        for (node, reach) in &mut self.nodes {
            if retained_set.contains(node.as_str()) {
                reach.identity_unknown = false;
                reach.model = None;
            }
        }
        let mut charged = self.checkpoint();
        let mut samples: Vec<_> = self
            .nodes
            .iter_mut()
            .filter(|(id, _)| active.binary_search(&id.as_str()).is_ok())
            .map(|(id, reach)| Sample {
                id,
                reach,
                answer: None,
                incomplete: false,
            })
            .collect();

        probe_batch(&mut samples, host, round_deadline, |sample| {
            let targets = sample.reach.saved.targets().into_iter().flatten();
            sample.probe_candidates(host, targets, CACHED_TIMEOUT, round_deadline);
        });
        let lookup_delay = host.now().saturating_sub(now).as_secs();
        let lookup_time = LookupStamp {
            boot: lookup_time.boot.clone(),
            uptime: lookup_time.uptime.saturating_add(lookup_delay),
            wall: lookup_time.wall.saturating_add(lookup_delay),
        };
        let resolve_remaining = round_deadline.saturating_sub(host.now());
        let mut due = Vec::new();
        for s in &mut samples {
            if s.needs_lookup()
                && s.reach
                    .saved
                    .last_lookup
                    .as_ref()
                    .is_none_or(|last| lookup_time.allows_lookup(last))
            {
                if resolve_remaining.is_zero() {
                    s.incomplete = true;
                } else {
                    let mut next = s.reach.saved.clone();
                    next.last_lookup = Some(lookup_time.clone());
                    charged.insert(s.id.to_owned(), next);
                    due.push(s.id.as_str());
                }
            }
        }

        // Persist the lookup charge before any discovery, including lookups interrupted by exit.
        let mut persisted = before;
        let mut checkpoint_error = None;
        if !due.is_empty() {
            let due_set: BTreeSet<&str> = due.iter().copied().collect();
            match save_checkpoint(store, &charged, host, round_deadline) {
                Ok(()) => {
                    persisted = charged;
                    self.checkpoint_dirty = false;
                    for sample in &mut samples {
                        if let Some(saved) = persisted.get(sample.id.as_str()) {
                            sample.reach.saved.last_lookup = saved.last_lookup.clone();
                        }
                    }
                    let resolve_budget =
                        RESOLVE_TIMEOUT.min(round_deadline.saturating_sub(host.now()));
                    let candidates = if resolve_budget.is_zero() {
                        BTreeMap::new()
                    } else {
                        host.resolve(&due, resolve_budget)
                    };
                    let resolve_cut =
                        resolve_budget < RESOLVE_TIMEOUT && host.now() >= round_deadline;
                    probe_batch(&mut samples, host, round_deadline, |sample| {
                        if sample.has_verified() || !due_set.contains(sample.id.as_str()) {
                            return;
                        }
                        if let Some(addresses) =
                            candidates.get(sample.id.as_str()).filter(|v| !v.is_empty())
                        {
                            let tried = sample.reach.saved.targets();
                            sample.reach.saved.candidates = [
                                addresses.first().copied(),
                                addresses
                                    .get(1)
                                    .copied()
                                    .filter(|addr| Some(addr) != addresses.first()),
                            ];
                            let untried = sample
                                .reach
                                .saved
                                .candidates
                                .into_iter()
                                .flatten()
                                .filter(|&address| !tried.contains(&Some(address)));
                            sample.probe_candidates(host, untried, MODEL_TIMEOUT, round_deadline);
                        } else if resolve_cut {
                            sample.incomplete = true;
                        }
                    });
                }
                Err(error) => {
                    for sample in &mut samples {
                        if due_set.contains(sample.id.as_str()) {
                            sample.incomplete = true;
                        }
                    }
                    checkpoint_error = Some(error);
                }
            }
        }

        for sample in samples {
            if sample.answer.is_none() && sample.incomplete {
                sample.reach.identity_unknown = false;
                sample.reach.model = None;
            } else {
                sample.reach.record(sample.answer);
            }
        }
        let after = self.checkpoint();
        self.checkpoint_dirty |= after != persisted;
        if let Some(error) = checkpoint_error {
            return Err(error);
        }
        if self.checkpoint_dirty {
            save_checkpoint(store, &after, host, round_deadline)?;
            self.checkpoint_dirty = false;
        }
        Ok(())
    }

    fn checkpoint(&self) -> BTreeMap<String, ReachCheckpoint> {
        self.nodes
            .iter()
            .map(|(id, reach)| (id.clone(), reach.saved.clone()))
            .collect()
    }

    pub fn node(&self, node: &str) -> Option<&NodeReach> {
        self.nodes.get(node)
    }
}

/// The addresses the fleet round knows for each node, the one that last answered first.
pub(crate) fn known_hosts(store: &Store) -> io::Result<BTreeMap<String, Vec<String>>> {
    let Some(snapshot) = store.load_fleet_reach(MAX_CHECKPOINT_BYTES as i64)? else {
        return Ok(BTreeMap::new());
    };
    let checkpoint: BTreeMap<String, ReachCheckpoint> = serde_json::from_str(&snapshot)?;
    let host = |address: SocketAddr| match address {
        SocketAddr::V6(v6) if v6.scope_id() != 0 => format!("{}%{}", v6.ip(), v6.scope_id()),
        _ => address.ip().to_string(),
    };
    Ok(checkpoint
        .into_iter()
        .map(|(id, reach)| {
            let mut hosts: Vec<String> = Vec::new();
            for address in reach.targets().into_iter().flatten().map(host) {
                if !hosts.contains(&address) {
                    hosts.push(address);
                }
            }
            (id, hosts)
        })
        .collect())
}

fn save_checkpoint(
    store: &mut Store,
    snapshot: &BTreeMap<String, ReachCheckpoint>,
    host: &dyn FleetHost,
    deadline: Duration,
) -> io::Result<()> {
    let json = serde_json::to_string(snapshot)?;
    if json.len() > MAX_CHECKPOINT_BYTES {
        return Err(io::Error::other("fleet reach checkpoint too large"));
    }
    store.save_fleet_reach(&json, deadline.saturating_sub(host.now()))
}

pub struct FleetRunner {
    state: RunnerState,
    failures: u32,
    next_attempt: Duration,
}

enum RunnerState {
    Unloaded,
    Loaded {
        store: Store,
        fleet: Fleet,
        pending_save: bool,
    },
}

impl Default for FleetRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl FleetRunner {
    pub fn new() -> Self {
        Self {
            state: RunnerState::Unloaded,
            failures: 0,
            next_attempt: Duration::ZERO,
        }
    }

    fn retry_delay(failures: u32) -> Duration {
        let shift = failures.saturating_sub(1).min(4);
        STORE_RETRY_INITIAL
            .saturating_mul(1 << shift)
            .min(STORE_RETRY_MAX)
    }

    pub fn fleet(&self) -> Option<&Fleet> {
        match &self.state {
            RunnerState::Unloaded => None,
            RunnerState::Loaded { fleet, .. } => Some(fleet),
        }
    }

    pub fn step(
        &mut self,
        now: Duration,
        lookup_time: &LookupStamp,
        inventory: &WatchedPairings,
        host: &dyn FleetHost,
        mut open_store: impl FnMut() -> io::Result<Store>,
    ) -> io::Result<Duration> {
        if now < self.next_attempt {
            return Ok(self.next_attempt);
        }
        if matches!(self.state, RunnerState::Unloaded) {
            match open_store().and_then(|store| {
                let fleet = Fleet::load(&store)?;
                Ok((store, fleet))
            }) {
                Ok((store, fleet)) => {
                    self.failures = 0;
                    self.state = RunnerState::Loaded {
                        store,
                        fleet,
                        pending_save: false,
                    };
                }
                Err(error) => {
                    self.failures = self.failures.saturating_add(1);
                    eprintln!("cannot load fleet reach state: {error}");
                    if self.failures >= MAX_STORE_FAILURES {
                        return Err(error);
                    }
                    let wake = now.saturating_add(Self::retry_delay(self.failures));
                    self.next_attempt = wake;
                    return Ok(wake);
                }
            }
        }
        let RunnerState::Loaded {
            store,
            fleet,
            pending_save,
        } = &mut self.state
        else {
            unreachable!()
        };
        if *pending_save {
            let snapshot = fleet.checkpoint();
            let retry_deadline = now.saturating_add(ROUND_BUDGET);
            match open_store().and_then(|mut reopened| {
                save_checkpoint(&mut reopened, &snapshot, host, retry_deadline)?;
                Ok(reopened)
            }) {
                Ok(reopened) => {
                    *store = reopened;
                    fleet.checkpoint_dirty = false;
                    *pending_save = false;
                    self.failures = 0;
                    // Start any due round with a fresh inventory and clock after the retry.
                    self.next_attempt = fleet.next_round.max(host.now());
                    return Ok(self.next_attempt);
                }
                Err(error) => {
                    self.failures = self.failures.saturating_add(1);
                    eprintln!("fleet model round: {error}");
                    if self.failures >= MAX_STORE_FAILURES {
                        return Err(error);
                    }
                    let wake = now.saturating_add(Self::retry_delay(self.failures));
                    self.next_attempt = wake;
                    return Ok(wake);
                }
            }
        }
        match fleet.tick_inventory(now, lookup_time, inventory, host, store) {
            Ok(()) => {
                self.failures = 0;
                self.next_attempt = fleet.next_round;
                Ok(fleet.next_round)
            }
            Err(error) => {
                self.failures = self.failures.saturating_add(1);
                eprintln!("fleet model round: {error}");
                if self.failures >= MAX_STORE_FAILURES {
                    return Err(error);
                }
                *pending_save = true;
                let wake = now.saturating_add(Self::retry_delay(self.failures));
                self.next_attempt = wake;
                Ok(wake)
            }
        }
    }
}

struct Sample<'a> {
    id: &'a String,
    reach: &'a mut NodeReach,
    answer: Option<(SocketAddr, ModelAnswer)>,
    incomplete: bool,
}

impl Sample<'_> {
    fn has_verified(&self) -> bool {
        matches!(self.answer, Some((_, ModelAnswer::Verified(_))))
    }

    fn needs_lookup(&self) -> bool {
        match &self.answer {
            None => true,
            Some((_, ModelAnswer::IdentityUnknown)) => self.reach.saved.last_good.is_some(),
            Some((_, ModelAnswer::Verified(_))) => false,
        }
    }

    fn probe_candidates(
        &mut self,
        host: &dyn FleetHost,
        addresses: impl IntoIterator<Item = SocketAddr>,
        want: Duration,
        round_deadline: Duration,
    ) {
        for address in addresses {
            if self.has_verified() {
                return;
            }
            let remaining = round_deadline.saturating_sub(host.now());
            if remaining.is_zero() {
                self.incomplete = true;
                return;
            }
            let budget = want.min(remaining);
            match probe_model(host, self.id, address, budget) {
                Some(ModelAnswer::Verified(model)) => {
                    self.answer = Some((address, ModelAnswer::Verified(model)));
                    return;
                }
                Some(ModelAnswer::IdentityUnknown) => {
                    if self.answer.is_none() {
                        self.answer = Some((address, ModelAnswer::IdentityUnknown));
                    }
                }
                None if budget < want && host.now() >= round_deadline => {
                    self.incomplete = true;
                    return;
                }
                None => {}
            }
        }
    }
}

fn probe_batch(
    samples: &mut [Sample<'_>],
    host: &dyn FleetHost,
    round_deadline: Duration,
    probe: impl Fn(&mut Sample<'_>) + Sync,
) {
    // Enforce the overall 25-second round deadline (10s longest timeout + 15s, §6.1) across waves.
    for wave in samples.chunks_mut(PROBE_WORKERS) {
        if host.now() >= round_deadline {
            for sample in wave {
                probe(sample);
            }
            continue;
        }
        std::thread::scope(|scope| {
            for sample in wave {
                let probe = &probe;
                scope.spawn(move || probe(sample));
            }
        });
    }
}

enum ModelAnswer {
    IdentityUnknown,
    Verified(Option<ModelReading>),
}

fn probe_model(
    host: &dyn FleetHost,
    node: &str,
    address: SocketAddr,
    timeout: Duration,
) -> Option<ModelAnswer> {
    let deadline = host.now().saturating_add(timeout);
    let response = host.model_get(node, address, "/v1/models", timeout).ok()?;
    let (authenticated, response) = match response {
        ProbeReply::Authenticated(response) => (true, response),
        ProbeReply::Advisory(ModelResponse { node_id, response }) => {
            if node_id.is_some_and(|id| id != node) {
                return None;
            }
            (false, response)
        }
    };
    if serves_only_its_primary(&response) {
        // Alive; its model answers on the link port alone.
        return Some(if authenticated {
            ModelAnswer::Verified(None)
        } else {
            ModelAnswer::IdentityUnknown
        });
    }
    if !(200..300).contains(&response.status) {
        return None;
    }
    let models: Value = serde_json::from_str(&response.body).ok()?;
    let models = models.get("data")?.as_array()?;
    if !authenticated {
        return Some(ModelAnswer::IdentityUnknown);
    }
    let Some(model) = models.first() else {
        return Some(ModelAnswer::Verified(None));
    };
    let id = model.get("id")?.as_str()?.to_owned();
    let context = model
        .get("max_model_len")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let remaining = deadline.saturating_sub(host.now());
    let load = if remaining.is_zero() {
        None
    } else {
        match host.model_get(node, address, "/metrics", remaining) {
            Ok(ProbeReply::Authenticated(response)) if (200..300).contains(&response.status) => {
                Some(request_load(&response.body))
            }
            _ => None,
        }
    };
    Some(ModelAnswer::Verified(Some(ModelReading {
        id,
        context,
        load,
    })))
}

/// Whether a paired node refused this read because its public port serves its primary's link only
/// (FRONTDOOR R36; `PRIMARY_ONLY_CODE` in `model_gate_service.py`).
fn serves_only_its_primary(response: &crate::host::HttpResponse) -> bool {
    response.status == 403
        && serde_json::from_str::<Value>(&response.body)
            .is_ok_and(|body| body["error"]["code"] == "primary_only")
}

fn request_load(metrics: &str) -> f64 {
    metrics
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let end = line.find(|c: char| c == '{' || c.is_whitespace())?;
            let name = &line[..end];
            let rest = &line[end..];
            let values = if rest.starts_with('{') {
                rest.split_once('}')?.1
            } else {
                rest
            };
            if !values.starts_with(char::is_whitespace) {
                return None;
            }
            match name {
                "sglang:num_running_reqs"
                | "sglang:num_queue_reqs"
                | "vllm:num_requests_running"
                | "vllm:num_requests_waiting" => values
                    .split_whitespace()
                    .next()?
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite()),
                _ => None,
            }
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::HttpResponse;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Condvar, Mutex};

    const PAIR: &str = "node-a";
    const OTHER: &str = "node-b";

    #[derive(Clone, Copy, Debug)]
    enum Peer {
        Verified,
        Legacy,
        Advisory(&'static str),
        /// A node of the cluster that refuses everyone but its primary's link.
        PrimaryOnly,
        /// The same refusal from a peer that did not prove who it is.
        UnprovenPrimaryOnly,
        /// A proven node that refuses for another reason.
        Forbidden,
    }

    struct SlowWave {
        peers: usize,
        arrived: Mutex<usize>,
        ready: Condvar,
    }

    impl SlowWave {
        /// Every read of the wave starts before the clock moves. Only the silent peers wait for
        /// it. The limit is real time for a slow machine; a passing test never waits that long.
        fn read(&self, clock: &AtomicU64, timeout: Duration, answers: bool) {
            let mut arrived = self.arrived.lock().unwrap();
            *arrived += 1;
            if *arrived == self.peers {
                clock.fetch_add(timeout.as_millis() as u64, Ordering::Relaxed);
                self.ready.notify_all();
            } else if !answers {
                let (_arrived, result) = self
                    .ready
                    .wait_timeout_while(arrived, Duration::from_secs(60), |count| {
                        *count < self.peers
                    })
                    .unwrap();
                assert!(!result.timed_out(), "the wave was not concurrent");
            }
        }
    }

    #[derive(Default)]
    struct FakeHost {
        discovered: BTreeMap<String, Vec<SocketAddr>>,
        answering: BTreeMap<SocketAddr, Peer>,
        clock: AtomicU64,
        real_time_since: Option<Instant>,
        lookups: Mutex<Vec<(u64, Vec<String>)>>,
        reads: Mutex<Vec<(u64, SocketAddr, String)>>,
        metrics: Option<&'static str>,
        resolve_delay: Duration,
        slow_waves: Vec<SlowWave>,
    }

    impl FakeHost {
        fn tick(&self, fleet: &mut Fleet, store: &mut Store, seconds: u64, paired: &[&str]) {
            self.clock.store(seconds * 1000, Ordering::Relaxed);
            let stamp = LookupStamp {
                boot: "same-boot".into(),
                uptime: seconds,
                wall: 10_000,
            };
            fleet.tick(self.now(), &stamp, paired, self, store).unwrap();
        }
    }

    impl FleetHost for FakeHost {
        fn now(&self) -> Duration {
            Duration::from_millis(self.clock.load(Ordering::Relaxed))
                + self
                    .real_time_since
                    .map_or(Duration::ZERO, |start| start.elapsed())
        }

        fn resolve(&self, nodes: &[&str], timeout: Duration) -> BTreeMap<String, Vec<SocketAddr>> {
            assert!(!timeout.is_zero() && timeout <= RESOLVE_TIMEOUT);
            let spent = self.resolve_delay.min(timeout).as_millis() as u64;
            self.clock.fetch_add(spent, Ordering::Relaxed);
            self.lookups.lock().unwrap().push((
                self.now().as_secs(),
                nodes.iter().map(|node| (*node).to_owned()).collect(),
            ));
            nodes
                .iter()
                .filter_map(|&node| Some((node.to_owned(), self.discovered.get(node)?.clone())))
                .collect()
        }

        fn model_get(
            &self,
            _node: &str,
            address: SocketAddr,
            path: &str,
            timeout: Duration,
        ) -> io::Result<ProbeReply> {
            assert!(timeout <= MODEL_TIMEOUT);
            self.reads
                .lock()
                .unwrap()
                .push((self.now().as_secs(), address, path.to_owned()));
            if path == "/v1/models" && !self.slow_waves.is_empty() {
                let offset = usize::from(address.port() - 8100);
                let wave = (offset / 100) * 4 + (offset % 100) / PROBE_WORKERS;
                let answers = self.answering.contains_key(&address);
                self.slow_waves[wave].read(&self.clock, timeout, answers);
            }
            let peer = self
                .answering
                .get(&address)
                .ok_or(io::ErrorKind::TimedOut)?;
            let body = match path {
                "/v1/models" => r#"{"data":[{"id":"model","max_model_len":4096}]}"#,
                "/metrics" => self.metrics.ok_or(io::ErrorKind::TimedOut)?,
                _ => panic!("unexpected probe path: {path}"),
            };
            let (status, body) = match peer {
                Peer::PrimaryOnly | Peer::UnprovenPrimaryOnly => (
                    403,
                    r#"{"type":"error","error":{"message":"…","code":"primary_only"}}"#,
                ),
                Peer::Forbidden => (403, r#"{"error":{"message":"…","code":"other"}}"#),
                _ => (200, body),
            };
            let response = HttpResponse {
                status,
                body: body.into(),
                elapsed: Duration::ZERO,
            };
            Ok(match peer {
                Peer::UnprovenPrimaryOnly => ProbeReply::Advisory(ModelResponse {
                    node_id: Some(PAIR.into()),
                    response,
                }),
                Peer::Verified | Peer::PrimaryOnly | Peer::Forbidden => ProbeReply::Authenticated(response),
                Peer::Legacy => ProbeReply::Advisory(ModelResponse {
                    node_id: None,
                    response,
                }),
                Peer::Advisory(id) => ProbeReply::Advisory(ModelResponse {
                    node_id: Some((*id).into()),
                    response,
                }),
            })
        }
    }

    fn endpoint(port: u16) -> SocketAddr {
        (std::net::Ipv4Addr::LOCALHOST, port).into()
    }

    #[test]
    fn production_inputs_follow_the_fleet_switch_and_current_pairings() {
        let config = "/fixture/.config/dreamference";
        let host = crate::fake::FakeHost {
            home: Some("/fixture".into()),
            ..Default::default()
        }
        .file(&format!("{config}/node-id"), PAIR)
        .dir(
            &format!("{config}/nodes"),
            &["node-a.json", "node-b.json", "ended.json", "unpaired.json", "waiting.json", "wiped.json"],
        )
        .file(
            &format!("{config}/nodes/waiting.json"),
            r#"{"node":"waiting","name":"not confirmed","unconfirmed":true}"#,
        )
        .file(
            &format!("{config}/nodes/ended.json"),
            r#"{"node":"ended","name":"key given back","unpair_confirmed":true}"#,
        )
        .file(
            &format!("{config}/nodes/wiped.json"),
            r#"{"node":"wiped","name":"key wiped","wipe_confirmed":true}"#,
        )
        .file(
            &format!("{config}/nodes/node-a.json"),
            r#"{"node":"node-a","name":"local"}"#,
        )
        .file(
            &format!("{config}/nodes/node-b.json"),
            r#"{"node":"node-b","name":"paired"}"#,
        )
        .file(
            &format!("{config}/nodes/unpaired.json"),
            r#"{"node":"other","name":"mismatch"}"#,
        );
        assert!(watched_pairings(&host).is_empty());
        let host = host.file(
            &format!("{config}/config.toml"),
            "[monitor.fleet]\nenabled = true",
        );
        assert_eq!(watched_pairings(&host), [OTHER]);
        let host = host.file(
            &format!("{config}/node-advertise.json"),
            r#"{"primary":"node-b"}"#,
        );
        assert!(watched_pairings(&host).is_empty());
    }

    #[test]
    fn special_and_oversized_pairing_records_do_not_stall_a_valid_peer() {
        let (done, result) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let directory = tempfile::tempdir().unwrap();
            let dir = directory.path().join("nodes");
            std::fs::create_dir(&dir).unwrap();
            #[cfg(unix)]
            {
                use std::ffi::CString;
                use std::os::unix::ffi::OsStrExt;
                use std::os::unix::fs::symlink;
                let fifo = CString::new(dir.join("fifo.json").as_os_str().as_bytes()).unwrap();
                assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
                let symlink_target = directory.path().join("link-target.json");
                std::fs::write(&symlink_target, r#"{"node":"link","name":"linked"}"#).unwrap();
                symlink(symlink_target, dir.join("link.json")).unwrap();
            }
            #[cfg(not(unix))]
            std::fs::create_dir(dir.join("dir.json")).unwrap();
            std::fs::write(
                dir.join("node-b.json"),
                r#"{"node":"node-b","name":"paired"}"#,
            )
            .unwrap();
            let mut oversized = br#"{"node":"oversized","name":"large"}"#.to_vec();
            oversized.resize(MAX_PAIRING_BYTES + 1, b' ');
            std::fs::write(dir.join("oversized.json"), oversized).unwrap();

            let files = RealHost::new(std::path::PathBuf::from("/"));
            let inventory = scan_pairings(&files, dir.to_str().unwrap(), PAIR);
            assert_eq!(inventory.completeness, ScanCompleteness::Complete);
            assert_eq!(inventory.active, [OTHER]);
            #[cfg(unix)]
            assert_eq!(inventory.retained, ["fifo", "link", "oversized"]);
            #[cfg(not(unix))]
            assert_eq!(inventory.retained, ["dir", "oversized"]);

            let address = endpoint(8000);
            let host = FakeHost {
                discovered: [(OTHER.into(), vec![address])].into(),
                answering: [(address, Peer::Verified)].into(),
                ..FakeHost::default()
            };
            let mut runner = FleetRunner::new();
            runner
                .step(
                    Duration::ZERO,
                    &LookupStamp {
                        boot: "same-boot".into(),
                        uptime: 0,
                        wall: 10_000,
                    },
                    &inventory,
                    &host,
                    Store::in_memory,
                )
                .unwrap();
            assert_eq!(
                runner
                    .fleet()
                    .unwrap()
                    .node(OTHER)
                    .unwrap()
                    .last_good_address(),
                Some(address)
            );
            done.send(()).unwrap();
        });
        result
            .recv_timeout(Duration::from_secs(3))
            .expect("inventory and the valid peer must finish with a FIFO present");
        worker.join().unwrap();
    }

    #[test]
    fn fifty_slow_peers_are_all_sampled_each_minute_and_fail_after_three_rounds() {
        let paired: Vec<_> = (0..50).map(|id| format!("node-{id:02}")).collect();
        let refs: Vec<_> = paired.iter().map(String::as_str).collect();
        let mut fleet = Fleet::default();
        let mut store = Store::in_memory().unwrap();
        let discovered = paired
            .iter()
            .enumerate()
            .map(|(i, node)| (node.clone(), vec![endpoint(8100 + i as u16)]))
            .collect();
        let mut host = FakeHost {
            discovered,
            ..FakeHost::default()
        };
        for port in 8100..8150 {
            host.answering.insert(endpoint(port), Peer::Legacy);
        }
        host.tick(&mut fleet, &mut store, 0, &refs);
        host.answering.clear();
        for time in [60, 120, 180] {
            // Each wave advances the fake clock once, after all its peers start their reads.
            host.slow_waves = refs
                .chunks(PROBE_WORKERS)
                .map(|wave| SlowWave {
                    peers: wave.len(),
                    arrived: Mutex::new(0),
                    ready: Condvar::new(),
                })
                .collect();
            host.tick(&mut fleet, &mut store, time, &refs);
            assert!(
                paired
                    .iter()
                    .all(|node| fleet.node(node).unwrap().unreachable() == (time == 180))
            );
            let reads = host.reads.lock().unwrap();
            assert_eq!(
                reads
                    .iter()
                    .filter(|(at, _, _)| (time..time + 60).contains(at))
                    .count(),
                50
            );
            assert_eq!(host.now().as_secs(), time + 10);
        }
        assert_eq!(host.lookups.lock().unwrap().len(), 1);
    }

    #[test]
    fn failed_overlay_candidate_falls_back_to_the_advertised_port() {
        let mut fleet = Fleet::default();
        let mut store = Store::in_memory().unwrap();
        let overlay = endpoint(8000);
        let lan = endpoint(9002);
        let host = FakeHost {
            discovered: [(PAIR.into(), vec![overlay, lan])].into(),
            answering: [(lan, Peer::Verified)].into(),
            ..FakeHost::default()
        };
        host.tick(&mut fleet, &mut store, 0, &[PAIR]);
        assert_eq!(fleet.node(PAIR).unwrap().last_good_address(), Some(lan));
        let reads = host.reads.lock().unwrap();
        assert_eq!(
            reads.iter().map(|(_, addr, _)| *addr).collect::<Vec<_>>(),
            [overlay, lan, lan]
        );
    }

    #[test]
    fn discovered_socket_is_retried_after_restart_without_another_lookup() {
        let mut store = Store::in_memory().unwrap();
        let address = endpoint(9002);
        let mut host = FakeHost {
            discovered: [(PAIR.into(), vec![address])].into(),
            ..FakeHost::default()
        };
        let mut fleet = Fleet::default();
        host.tick(&mut fleet, &mut store, 0, &[PAIR]);
        assert_eq!(fleet.node(PAIR).unwrap().last_good_address(), None);
        let mut fleet = Fleet::load(&store).unwrap();
        host.answering.insert(address, Peer::Verified);
        host.tick(&mut fleet, &mut store, 60, &[PAIR]);
        assert_eq!(fleet.node(PAIR).unwrap().last_good_address(), Some(address));
        assert_eq!(host.lookups.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_node_that_serves_only_its_primary_is_reachable_without_a_model_reading() {
        for (peer, reachable, proven) in [
            (Peer::PrimaryOnly, true, true),
            (Peer::UnprovenPrimaryOnly, true, false),
            (Peer::Forbidden, false, false),
        ] {
            let mut fleet = Fleet::default();
            let mut store = Store::in_memory().unwrap();
            let address = endpoint(8000);
            let host = FakeHost {
                discovered: [(PAIR.into(), vec![address])].into(),
                answering: [(address, peer)].into(),
                ..FakeHost::default()
            };
            for time in [0, 60, 120, 180] {
                host.tick(&mut fleet, &mut store, time, &[PAIR]);
            }
            let reach = fleet.node(PAIR).unwrap();
            assert_eq!(reach.unreachable(), !reachable, "{peer:?}");
            assert_eq!(reach.last_good_address(), proven.then_some(address));
            assert_eq!(reach.identity_unknown(), reachable && !proven);
            assert!(reach.model().is_none());
            let reads = host.reads.lock().unwrap();
            assert!(reads.iter().all(|(_, _, path)| path == "/v1/models"));
        }
    }

    #[test]
    fn legacy_and_matching_advisory_identity_never_clear_verified_failure() {
        let mut fleet = Fleet::default();
        let mut store = Store::in_memory().unwrap();
        let address = endpoint(8000);
        let mut host = FakeHost {
            discovered: [(PAIR.into(), vec![address])].into(),
            answering: [(address, Peer::Legacy)].into(),
            ..FakeHost::default()
        };
        for time in [0, 60, 120, 180] {
            host.tick(&mut fleet, &mut store, time, &[PAIR]);
        }
        let reach = fleet.node(PAIR).unwrap();
        assert!(reach.identity_unknown());
        assert!(!reach.unreachable());
        assert_eq!(reach.last_good_address(), None);

        host.answering.insert(address, Peer::Advisory(OTHER));
        for time in [240, 300, 360] {
            host.tick(&mut fleet, &mut store, time, &[PAIR]);
        }
        assert!(fleet.node(PAIR).unwrap().unreachable());

        for (time, peer) in [(420, Peer::Advisory(PAIR)), (480, Peer::Legacy)] {
            host.answering.insert(address, peer);
            host.tick(&mut fleet, &mut store, time, &[PAIR]);
            let reach = fleet.node(PAIR).unwrap();
            assert!(reach.identity_unknown());
            assert!(reach.unreachable());
            assert!(reach.model().is_none());
        }
        host.answering.insert(address, Peer::Verified);
        host.tick(&mut fleet, &mut store, 540, &[PAIR]);
        assert!(!fleet.node(PAIR).unwrap().unreachable());
        assert_eq!(fleet.node(PAIR).unwrap().last_good_address(), Some(address));
    }

    #[test]
    fn restart_reuses_last_good_and_preserves_a_failed_lookup_charge() {
        let directory = tempfile::tempdir().unwrap();
        let db = directory.path().join("monitor.sqlite");
        let mut store = Store::open(&db).unwrap();
        let mut fleet = Fleet::load(&store).unwrap();
        let address = endpoint(8000);
        let mut host = FakeHost {
            discovered: [(PAIR.into(), vec![address])].into(),
            answering: [(address, Peer::Verified)].into(),
            ..FakeHost::default()
        };
        host.tick(&mut fleet, &mut store, 0, &[PAIR, OTHER]);
        drop(store);
        let mut store = Store::open(&db).unwrap();
        let mut fleet = Fleet::load(&store).unwrap();
        assert_eq!(fleet.node(PAIR).unwrap().last_good_address(), Some(address));
        host.tick(&mut fleet, &mut store, 60, &[PAIR, OTHER]);
        assert_eq!(host.lookups.lock().unwrap().len(), 1);
        host.tick(&mut fleet, &mut store, 3600, &[PAIR, OTHER]);
        assert_eq!(
            host.lookups.lock().unwrap()[1],
            (3600, vec![OTHER.to_string()])
        );

        host.answering.clear();
        host.tick(&mut fleet, &mut store, 3660, &[PAIR, OTHER]);
        assert_eq!(
            host.lookups.lock().unwrap()[2],
            (3660, vec![PAIR.to_string()])
        );
        let mut fleet = Fleet::load(&store).unwrap();
        host.tick(&mut fleet, &mut store, 3720, &[PAIR, OTHER]);
        assert_eq!(host.lookups.lock().unwrap().len(), 3);
    }

    #[test]
    fn cadence_uses_boot_uptime_despite_wall_jumps_and_fails_closed_on_rollback() {
        let last = LookupStamp {
            boot: "original".into(),
            uptime: 100,
            wall: 5_000,
        };
        let mut now = LookupStamp {
            boot: "original".into(),
            uptime: 3699,
            wall: 50_000,
        };
        assert!(!now.allows_lookup(&last));
        now.uptime += 1;
        assert!(now.allows_lookup(&last));
        now.boot = "after-reboot".into();
        now.wall = 1000;
        assert!(!now.allows_lookup(&last));
        now.wall = 8600;
        assert!(now.allows_lookup(&last));
    }

    #[test]
    fn timestamped_metrics_use_the_sample_and_keep_labels_with_spaces() {
        let mut fleet = Fleet::default();
        let mut store = Store::in_memory().unwrap();
        let address = endpoint(8000);
        let host = FakeHost {
            discovered: [(PAIR.into(), vec![address])].into(),
            answering: [(address, Peer::Verified)].into(),
            metrics: Some(concat!(
                "vllm:num_requests_running{model=\"a b\"} 2 1700000000000\n",
                "vllm:num_requests_waiting\t3\t1700000000000\n",
                "sglang:num_queue_reqs 4\n",
                "sglang:num_running_reqs NaN 1700000000000\n",
                "unrelated 100\n",
            )),
            ..FakeHost::default()
        };
        host.tick(&mut fleet, &mut store, 0, &[PAIR]);
        let model = fleet.node(PAIR).unwrap().model().unwrap();
        assert_eq!(model.id, "model");
        assert_eq!(model.context, 4096);
        assert_eq!(model.load, Some(9.0));
    }

    #[test]
    fn advisory_answers_never_hide_verified_alternatives_and_allow_hourly_rediscovery() {
        let mut fleet = Fleet::default();
        let mut store = Store::in_memory().unwrap();
        let overlay = endpoint(8000);
        let lan = endpoint(9002);
        let relocated = endpoint(9003);
        let mut host = FakeHost {
            discovered: [(PAIR.into(), vec![overlay, lan])].into(),
            answering: [
                (overlay, Peer::Advisory(PAIR)),
                (lan, Peer::Verified),
            ]
            .into(),
            ..FakeHost::default()
        };
        // Discovery tries past an answering advisory candidate to reach the verified peer.
        host.tick(&mut fleet, &mut store, 0, &[PAIR]);
        let reach = fleet.node(PAIR).unwrap();
        assert_eq!(reach.last_good_address(), Some(lan));
        assert!(!reach.identity_unknown());
        assert!(reach.model().is_some());

        // A peer marked unreachable recovers on its cached verified LAN socket even when
        // the cached overlay socket answers first with an advisory response.
        host.answering.clear();
        for time in [60, 120, 180] {
            host.tick(&mut fleet, &mut store, time, &[PAIR]);
        }
        assert!(fleet.node(PAIR).unwrap().unreachable());
        host.answering.insert(overlay, Peer::Legacy);
        host.tick(&mut fleet, &mut store, 240, &[PAIR]);
        assert!(fleet.node(PAIR).unwrap().unreachable());
        assert!(fleet.node(PAIR).unwrap().identity_unknown());
        host.answering.insert(lan, Peer::Verified);
        host.tick(&mut fleet, &mut store, 300, &[PAIR]);
        let reach = fleet.node(PAIR).unwrap();
        assert!(!reach.unreachable());
        assert!(!reach.identity_unknown());
        assert_eq!(reach.last_good_address(), Some(lan));
        assert_eq!(host.lookups.lock().unwrap().len(), 1);

        // When a formerly verified socket downgrades to advisory, FQ12 waits out the hour
        // and then rediscovers the newly relocated verified endpoint.
        host.discovered
            .insert(PAIR.into(), vec![lan, relocated]);
        host.answering.insert(lan, Peer::Legacy);
        host.answering.remove(&overlay);
        host.answering.insert(relocated, Peer::Verified);
        host.tick(&mut fleet, &mut store, 360, &[PAIR]);
        assert!(fleet.node(PAIR).unwrap().identity_unknown());
        assert_eq!(fleet.node(PAIR).unwrap().last_good_address(), Some(lan));
        assert_eq!(host.lookups.lock().unwrap().len(), 1);

        host.tick(&mut fleet, &mut store, 3600, &[PAIR]);
        let reach = fleet.node(PAIR).unwrap();
        assert!(!reach.identity_unknown());
        assert_eq!(reach.last_good_address(), Some(relocated));
        assert!(reach.model().is_some());
        assert_eq!(host.lookups.lock().unwrap().len(), 2);

        // Older advisory-only gates that were never verified keep answering without hourly browses.
        let mut legacy_fleet = Fleet::default();
        let mut legacy_store = Store::in_memory().unwrap();
        let mut legacy_host = FakeHost {
            discovered: [(OTHER.into(), vec![overlay])].into(),
            answering: [(overlay, Peer::Legacy)].into(),
            ..FakeHost::default()
        };
        legacy_host.tick(&mut legacy_fleet, &mut legacy_store, 0, &[OTHER]);
        assert!(legacy_fleet.node(OTHER).unwrap().identity_unknown());
        legacy_host.answering.clear();
        legacy_host.tick(&mut legacy_fleet, &mut legacy_store, 60, &[OTHER]);
        assert!(!legacy_fleet.node(OTHER).unwrap().identity_unknown());
        assert_eq!(legacy_fleet.node(OTHER).unwrap().failed_rounds(), 1);
        legacy_host.answering.insert(overlay, Peer::Legacy);
        for time in [120, 3600, 7200] {
            legacy_host.tick(&mut legacy_fleet, &mut legacy_store, time, &[OTHER]);
            let reach = legacy_fleet.node(OTHER).unwrap();
            assert!(reach.identity_unknown());
            assert!(!reach.unreachable());
            assert_eq!(reach.failed_rounds(), 1);
            assert_eq!(reach.last_good_address(), None);
        }
        assert_eq!(legacy_host.lookups.lock().unwrap().len(), 1);
        legacy_host.answering.clear();
        legacy_host.tick(&mut legacy_fleet, &mut legacy_store, 10_800, &[OTHER]);
        assert_eq!(legacy_host.lookups.lock().unwrap().len(), 2);
    }

    #[test]
    fn partial_inventory_scan_preserves_charge_socket_and_failures_across_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let db = directory.path().join("monitor.sqlite");
        let config = "/fixture/.config/dreamference";
        let pair_file = format!("{config}/nodes/{PAIR}.json");
        let other_file = format!("{config}/nodes/{OTHER}.json");
        let valid_pair = r#"{"node":"node-a","name":"first"}"#;
        let valid_other = r#"{"node":"node-b","name":"second"}"#;
        let mut fs_host = crate::fake::FakeHost {
            home: Some("/fixture".into()),
            ..Default::default()
        }
        .file(
            &format!("{config}/config.toml"),
            "[monitor.fleet]\nenabled = true",
        )
        .dir(
            &format!("{config}/nodes"),
            &["node-a.json", "node-b.json"],
        )
        .file(&pair_file, valid_pair)
        .file(&other_file, valid_other);

        let pair_addr = endpoint(8000);
        let other_addr = endpoint(8001);
        let mut net_host = FakeHost {
            discovered: [
                (PAIR.into(), vec![pair_addr]),
                (OTHER.into(), vec![other_addr]),
            ]
            .into(),
            answering: [
                (pair_addr, Peer::Verified),
                (other_addr, Peer::Verified),
            ]
            .into(),
            ..FakeHost::default()
        };
        let mut store = Store::open(&db).unwrap();
        let mut fleet = Fleet::load(&store).unwrap();
        let run_round = |fleet: &mut Fleet,
                         store: &mut Store,
                         fs_host: &crate::fake::FakeHost,
                         net_host: &FakeHost,
                         seconds: u64| {
            let inv = watched_inventory(fs_host);
            net_host.clock.store(seconds * 1000, Ordering::Relaxed);
            let stamp = LookupStamp {
                boot: "same-boot".into(),
                uptime: seconds,
                wall: 10_000 + seconds,
            };
            fleet
                .tick_inventory(net_host.now(), &stamp, &inv, net_host, store)
                .unwrap();
            inv
        };

        run_round(&mut fleet, &mut store, &fs_host, &net_host, 0);
        assert_eq!(net_host.lookups.lock().unwrap().len(), 1);
        net_host.answering.remove(&other_addr);
        run_round(&mut fleet, &mut store, &fs_host, &net_host, 60);
        assert_eq!(fleet.node(OTHER).unwrap().failed_rounds(), 1);
        assert_eq!(
            fleet.node(OTHER).unwrap().last_good_address(),
            Some(other_addr)
        );

        // Transient read failure on node-b while node-a changes state and forces a DB save.
        fs_host
            .read_errors
            .insert(other_file.clone(), io::ErrorKind::PermissionDenied);
        net_host.answering.remove(&pair_addr);
        let inv = run_round(&mut fleet, &mut store, &fs_host, &net_host, 120);
        assert_eq!(inv.active, [PAIR]);
        assert_eq!(inv.retained, [OTHER]);

        // Unparseable partial write on node-b also retains state without probing node-b.
        fs_host.read_errors.remove(&other_file);
        fs_host.files.insert(other_file.clone(), "{partial".into());
        net_host.answering.insert(pair_addr, Peer::Verified);
        let inv = run_round(&mut fleet, &mut store, &fs_host, &net_host, 180);
        assert_eq!(inv.active, [PAIR]);
        assert_eq!(inv.retained, [OTHER]);
        assert!(
            !net_host
                .reads
                .lock()
                .unwrap()
                .iter()
                .any(|(at, addr, _)| (120..240).contains(at) && *addr == other_addr)
        );

        // Reopen the SQLite checkpoint and restore node-b inside the hour.
        drop(store);
        let mut store = Store::open(&db).unwrap();
        let mut fleet = Fleet::load(&store).unwrap();
        let restored = fleet.node(OTHER).unwrap();
        assert_eq!(restored.last_good_address(), Some(other_addr));
        assert_eq!(restored.failed_rounds(), 1);

        fs_host
            .files
            .insert(other_file.clone(), valid_other.into());
        run_round(&mut fleet, &mut store, &fs_host, &net_host, 240);
        assert_eq!(net_host.lookups.lock().unwrap().len(), 1);
        assert_eq!(fleet.node(OTHER).unwrap().failed_rounds(), 2);
        assert!(!fleet.node(OTHER).unwrap().unreachable());

        run_round(&mut fleet, &mut store, &fs_host, &net_host, 300);
        assert!(fleet.node(OTHER).unwrap().unreachable());

        // A complete scan with only an unreadable record still prunes a removed peer.
        let nodes_dir = format!("{config}/nodes");
        fs_host
            .dirs
            .insert(nodes_dir.clone(), vec!["node-b.json".into()]);
        fs_host.files.remove(&pair_file);
        fs_host.files.insert(other_file.clone(), "{partial".into());
        let inv = run_round(&mut fleet, &mut store, &fs_host, &net_host, 360);
        assert_eq!(inv.completeness, ScanCompleteness::Complete);
        assert!(inv.active.is_empty());
        assert_eq!(inv.retained, [OTHER]);
        let mut fleet = Fleet::load(&store).unwrap();
        assert!(fleet.node(PAIR).is_none());
        assert!(fleet.node(OTHER).unwrap().unreachable());

        // An unavailable directory preserves the checkpoint, including the hourly charge.
        let before = fleet.checkpoint();
        fs_host.dirs.remove(&nodes_dir);
        let inv = run_round(&mut fleet, &mut store, &fs_host, &net_host, 420);
        assert_eq!(inv.completeness, ScanCompleteness::Unavailable);
        assert_eq!(fleet.checkpoint(), before);
        assert_eq!(Fleet::load(&store).unwrap().checkpoint(), before);

        // A complete scan after removal of the final pairing clears it even across reopen.
        fs_host.dirs.insert(nodes_dir.clone(), Vec::new());
        fs_host.files.remove(&other_file);
        let inv = run_round(&mut fleet, &mut store, &fs_host, &net_host, 480);
        assert_eq!(inv.completeness, ScanCompleteness::Complete);
        assert!(fleet.node(OTHER).is_none());
        drop(store);
        let mut store = Store::open(&db).unwrap();
        let mut fleet = Fleet::load(&store).unwrap();
        assert!(fleet.node(OTHER).is_none());

        let replacement = endpoint(8002);
        fs_host.dirs.insert(nodes_dir, vec!["node-b.json".into()]);
        fs_host.files.insert(other_file, valid_other.into());
        net_host.discovered.insert(OTHER.into(), vec![replacement]);
        net_host.answering.insert(replacement, Peer::Verified);
        run_round(&mut fleet, &mut store, &fs_host, &net_host, 540);
        let enrolled = fleet.node(OTHER).unwrap();
        assert_eq!(enrolled.failed_rounds(), 0);
        assert_eq!(enrolled.last_good_address(), Some(replacement));
        assert_eq!(net_host.lookups.lock().unwrap().last().unwrap().0, 540);
        assert!(
            !net_host
                .reads
                .lock()
                .unwrap()
                .iter()
                .any(|(at, addr, _)| { *at == 540 && *addr == other_addr })
        );
    }

    #[test]
    fn fifty_peers_with_two_cached_sockets_due_lookup_and_replacements_stop_at_deadline() {
        let paired: Vec<_> = (0..50).map(|id| format!("node-{id:02}")).collect();
        let refs: Vec<_> = paired.iter().map(String::as_str).collect();
        let mut fleet = Fleet::default();
        let mut store = Store::in_memory().unwrap();
        let initial_discovered: BTreeMap<_, _> = paired
            .iter()
            .enumerate()
            .map(|(i, node)| {
                (
                    node.clone(),
                    vec![endpoint(8100 + i as u16), endpoint(8200 + i as u16)],
                )
            })
            .collect();
        let mut host = FakeHost {
            discovered: initial_discovered,
            ..FakeHost::default()
        };
        for i in 0..50u16 {
            host.answering.insert(endpoint(8100 + i), Peer::Legacy);
        }
        host.tick(&mut fleet, &mut store, 0, &refs);
        assert_eq!(host.lookups.lock().unwrap().len(), 1);

        // At t = 3600 all 50 peers time out on both cached sockets (8 waves * 2.5s = 20s),
        // run one due batch lookup (2s -> 22s), and enter replacement probing with 3s left.
        // Wave 0's node-00 authenticates 8300 while node-01..12 time out at 25s; nothing runs past 25s.
        host.answering.clear();
        host.answering.insert(endpoint(8300), Peer::Verified);
        host.discovered = paired
            .iter()
            .enumerate()
            .map(|(i, node)| {
                (
                    node.clone(),
                    vec![endpoint(8300 + i as u16), endpoint(8400 + i as u16)],
                )
            })
            .collect();
        host.resolve_delay = Duration::from_secs(2);
        let mut waves: Vec<SlowWave> = (0..2)
            .flat_map(|_| {
                refs.chunks(PROBE_WORKERS).map(|wave| SlowWave {
                    peers: wave.len(),
                    arrived: Mutex::new(0),
                    ready: Condvar::new(),
                })
            })
            .collect();
        waves.push(SlowWave {
            peers: PROBE_WORKERS,
            arrived: Mutex::new(0),
            ready: Condvar::new(),
        });
        host.slow_waves = waves;

        host.tick(&mut fleet, &mut store, 3600, &refs);
        assert_eq!(host.now(), Duration::from_secs(3600) + ROUND_BUDGET);
        assert!(!fleet.due(Duration::from_secs(3659)));
        assert!(fleet.due(Duration::from_secs(3660)));
        assert_eq!(
            fleet.node("node-00").unwrap().last_good_address(),
            Some(endpoint(8300))
        );
        for node in &paired[1..] {
            let reach = fleet.node(node).unwrap();
            assert_eq!(reach.failed_rounds(), 0, "unattempted probe counted for {node}");
            assert!(!reach.unreachable());
        }
        {
            let reads = host.reads.lock().unwrap();
            assert!(
                !reads
                    .iter()
                    .any(|(at, addr, _)| *at >= 3600
                        && (addr.port() >= 8400 || (8313..8350).contains(&addr.port())))
            );
        }

        // Next 60s cadence round uses the persisted replacement candidates without another lookup.
        host.slow_waves.clear();
        host.resolve_delay = Duration::ZERO;
        host.answering.insert(endpoint(8449), Peer::Verified);
        host.tick(&mut fleet, &mut store, 3660, &refs);
        assert_eq!(host.lookups.lock().unwrap().len(), 2);
        assert_eq!(
            fleet.node("node-49").unwrap().last_good_address(),
            Some(endpoint(8449))
        );
    }

    #[test]
    fn contended_sqlite_round_writes_stop_at_the_deadline_and_retry_before_probing() {
        for final_save in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let db = directory.path().join("monitor.sqlite");
            let mut store = Store::open(&db).unwrap();
            let address = endpoint(8000);
            if final_save {
                let saved = ReachCheckpoint {
                    last_good: Some(address),
                    failed_rounds: 1,
                    ..ReachCheckpoint::default()
                };
                let snapshot = BTreeMap::from([(PAIR.to_owned(), saved)]);
                store
                    .save_fleet_reach(&serde_json::to_string(&snapshot).unwrap(), Duration::ZERO)
                    .unwrap();
            }
            let reader = Store::open(&db).unwrap();
            let before = Fleet::load(&reader).unwrap().checkpoint();
            let writer = rusqlite::Connection::open(&db).unwrap();
            writer.execute_batch("BEGIN IMMEDIATE").unwrap();
            let inventory = WatchedPairings {
                completeness: ScanCompleteness::Complete,
                active: vec![PAIR.into()],
                retained: Vec::new(),
            };
            let stamp_at = |seconds| LookupStamp {
                boot: "same-boot".into(),
                uptime: seconds,
                wall: 10_000 + seconds,
            };
            let mut host = FakeHost {
                discovered: [(PAIR.into(), vec![address])].into(),
                answering: [(address, Peer::Verified)].into(),
                ..FakeHost::default()
            };
            // Advance through the earlier part of the round without sleeping, then
            // include real elapsed time while SQLite waits on the competing writer.
            // A loaded machine can keep this thread from running for a while: 1.5 s are left, so a
            // stall before the write does not use them up and skip the write this test is about.
            host.clock.store(23_500, Ordering::Relaxed);
            host.real_time_since = Some(Instant::now());
            let mut runner = FleetRunner::new();
            let mut opened = Some(store);
            let next = runner
                .step(Duration::ZERO, &stamp_at(0), &inventory, &host, || {
                    Ok(opened.take().unwrap())
                })
                .unwrap();
            assert!(next < MODEL_INTERVAL, "the failed write must be retried");
            // The write waited for no more than the time left of the round: the busy timeout it
            // set is the number to check (the store's own limit is 5 s), as the real time it took
            // also counts how long a loaded machine kept this thread from running.
            let waited = match &runner.state {
                RunnerState::Loaded { store, .. } => store.busy_timeout(),
                _ => panic!("the runner keeps its store after a failed write"),
            };
            assert!(waited <= Duration::from_millis(1500), "waited {waited:?}");
            assert!(host.lookups.lock().unwrap().is_empty());
            let reads = host.reads.lock().unwrap().len();
            assert_eq!(reads > 0, final_save);
            assert_eq!(Fleet::load(&reader).unwrap().checkpoint(), before);

            writer.execute_batch("ROLLBACK").unwrap();
            host.real_time_since = None;
            host.clock.store(60_000, Ordering::Relaxed);
            let now = host.now();
            let next = runner
                .step(now, &stamp_at(60), &inventory, &host, || Store::open(&db))
                .unwrap();
            assert_eq!(next, now);
            assert_eq!(host.reads.lock().unwrap().len(), reads);
            assert!(host.lookups.lock().unwrap().is_empty());
            let persisted = Fleet::load(&reader).unwrap();
            let reach = persisted.node(PAIR).unwrap();
            assert_eq!(reach.failed_rounds(), 0);
            assert!(reach.saved.last_lookup.is_none());
            assert_eq!(reach.last_good_address(), final_save.then_some(address));

            runner
                .step(now, &stamp_at(60), &inventory, &host, || Store::open(&db))
                .unwrap();
            assert!(host.reads.lock().unwrap().len() > reads);
            assert_eq!(host.lookups.lock().unwrap().len(), usize::from(!final_save));
        }
    }

    #[test]
    fn startup_store_errors_keep_discovery_closed_retry_bounded_and_recover_charge() {
        let directory = tempfile::tempdir().unwrap();
        let db = directory.path().join("monitor.sqlite");
        let corrupt_db = directory.path().join("corrupt.sqlite");
        {
            let mut corrupt = Store::open(&corrupt_db).unwrap();
            corrupt
                .save_fleet_reach("not-json", Duration::ZERO)
                .unwrap();
        }
        let inventory = WatchedPairings {
            completeness: ScanCompleteness::Complete,
            active: vec![PAIR.into()],
            retained: Vec::new(),
        };
        let host = FakeHost {
            discovered: [(PAIR.into(), vec![endpoint(8000)])].into(),
            ..FakeHost::default()
        };
        let stamp_at = |seconds: u64| LookupStamp {
            boot: "same-boot".into(),
            uptime: seconds,
            wall: 10_000 + seconds,
        };

        // Initial run records the hourly lookup charge at t = 0 in db.
        let mut initial = FleetRunner::new();
        host.clock.store(0, Ordering::Relaxed);
        initial
            .step(host.now(), &stamp_at(0), &inventory, &host, || Store::open(&db))
            .unwrap();
        assert_eq!(host.lookups.lock().unwrap().len(), 1);
        drop(initial);

        // Restart at t = 60: transient open error, then unreadable checkpoint load error, then recovery.
        let mut restarted = FleetRunner::new();
        host.clock.store(60_000, Ordering::Relaxed);
        let wake1 = restarted
            .step(host.now(), &stamp_at(60), &inventory, &host, || {
                Err(io::ErrorKind::PermissionDenied.into())
            })
            .unwrap();
        assert!(wake1 > Duration::from_secs(60) && wake1 <= Duration::from_secs(60) + STORE_RETRY_MAX);
        assert!(restarted.fleet().is_none());
        assert_eq!(host.lookups.lock().unwrap().len(), 1);
        assert_eq!(host.reads.lock().unwrap().len(), 1);

        host.clock.store(wake1.as_millis() as u64, Ordering::Relaxed);
        let wake2 = restarted
            .step(
                host.now(),
                &stamp_at(wake1.as_secs()),
                &inventory,
                &host,
                || Store::open(&corrupt_db),
            )
            .unwrap();
        assert!(wake2 > wake1 && wake2 - wake1 <= STORE_RETRY_MAX);
        assert!(restarted.fleet().is_none());
        assert_eq!(host.lookups.lock().unwrap().len(), 1);
        assert_eq!(host.reads.lock().unwrap().len(), 1);

        host.clock.store(wake2.as_millis() as u64, Ordering::Relaxed);
        let next = restarted
            .step(
                host.now(),
                &stamp_at(wake2.as_secs()),
                &inventory,
                &host,
                || Store::open(&db),
            )
            .unwrap();
        assert_eq!(next, wake2 + MODEL_INTERVAL);
        assert!(restarted.fleet().is_some());
        assert_eq!(host.lookups.lock().unwrap().len(), 1);

        host.clock.store(3600_000, Ordering::Relaxed);
        restarted
            .step(host.now(), &stamp_at(3600), &inventory, &host, || Store::open(&db))
            .unwrap();
        assert_eq!(host.lookups.lock().unwrap().len(), 2);

        // Persistent store failure surfaces Err after bounded retries while keeping discovery closed.
        let mut broken = FleetRunner::new();
        let mut now = Duration::from_secs(100);
        let mut saw_err = false;
        for _ in 0..=MAX_STORE_FAILURES {
            host.clock.store(now.as_millis() as u64, Ordering::Relaxed);
            match broken.step(now, &stamp_at(now.as_secs()), &inventory, &host, || {
                Store::open(&corrupt_db)
            }) {
                Ok(wake) => {
                    assert!(wake - now <= STORE_RETRY_MAX);
                    now = wake;
                }
                Err(_) => {
                    saw_err = true;
                    break;
                }
            }
        }
        assert!(saw_err);
        assert_eq!(host.lookups.lock().unwrap().len(), 2);
    }
}
