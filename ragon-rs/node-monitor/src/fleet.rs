//! The primary's model-port round (FLEET_MONITORING §5.9, FQ12).

use crate::fleet_config::fleet_enabled;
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
const PAIRING_RESOLVER: &str = "import json,sys; from dreamference.node.node_pairing import NodePairing; print(json.dumps(NodePairing.model_probe_addresses(sys.argv[1:])))";
const UNREACHABLE_AFTER: u8 = 3;
const MAX_NODES: usize = 50;
const PROBE_WORKERS: usize = 13;
const MAX_CHECKPOINT_BYTES: usize = 32 * 1024;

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
        if self.host.root != std::path::Path::new("/") {
            return Vec::new();
        }
        watched_pairings(self.host)
    }

    /// Run separately from the local sampler and its service-manager heartbeat.
    pub fn run(&self, mut store: Store) {
        let mut fleet = match Fleet::load(&store) {
            Ok(fleet) => fleet,
            Err(error) => {
                eprintln!("cannot load fleet reach state: {error}");
                return;
            }
        };
        let clock = LookupClock::new(self.host, self.now());
        loop {
            let time = self.now();
            let watched = self.watched_pairings();
            let paired: Vec<_> = watched.iter().map(String::as_str).collect();
            if let Err(error) = fleet.tick(time, &clock.stamp(time), &paired, self, &mut store) {
                eprintln!("fleet model round: {error}");
            }
            std::thread::sleep(fleet.next_round.saturating_sub(self.now()));
        }
    }
}

fn watched_pairings(host: &dyn Host) -> Vec<String> {
    let Some(home) = host.home() else {
        return Vec::new();
    };
    let config_dir = format!("{home}/.config/dreamference");
    let config = host
        .read_file(&format!("{config_dir}/config.toml"))
        .unwrap_or_default();
    if !fleet_enabled(&config) {
        return Vec::new();
    }
    let advert = host
        .read_file(&format!("{config_dir}/node-advertise.json"))
        .unwrap_or_default();
    let advert = serde_json::from_str::<Value>(&advert).unwrap_or_default();
    if advert
        .get("primary")
        .and_then(Value::as_str)
        .is_some_and(|id| !id.is_empty())
    {
        return Vec::new();
    }
    let local = host
        .read_file(&format!("{config_dir}/node-id"))
        .unwrap_or_default();
    let dir = format!("{config_dir}/nodes");
    host.list_dir(&dir)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|file| {
            let id = file.strip_suffix(".json")?;
            if id == local.trim()
                || id.is_empty()
                || id.len() > 64
                || !id.as_bytes()[0].is_ascii_alphanumeric()
                || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            {
                return None;
            }
            let record = host.read_file(&format!("{dir}/{file}")).ok()?;
            let record = serde_json::from_str::<Value>(&record).ok()?;
            (record.get("node")?.as_str()? == id && !record.get("name")?.as_str()?.is_empty())
                .then(|| id.to_owned())
        })
        .collect()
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
struct LookupClock {
    boot: String,
    uptime: u64,
    wall: u64,
    origin: Duration,
}

impl LookupClock {
    fn new(host: &RealHost, origin: Duration) -> Self {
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

    fn stamp(&self, elapsed: Duration) -> LookupStamp {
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
    fn allows_lookup(&self, last: &Self) -> bool {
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
        if targets[0].is_none() {
            targets[0] = self.last_answered;
        } else if targets[1].is_some() && targets[1] == self.last_answered {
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
        if !self.due(now) {
            return Ok(());
        }
        self.next_round = now.saturating_add(MODEL_INTERVAL);
        // Keep the checkpoint while fleet monitoring is disabled or pairing files are unavailable.
        if paired.is_empty() {
            return Ok(());
        }
        let before = self.checkpoint();
        let paired: BTreeSet<_> = paired.iter().copied().collect();
        let paired: Vec<_> = paired.into_iter().take(MAX_NODES).collect();
        self.nodes
            .retain(|node, _| paired.binary_search(&node.as_str()).is_ok());
        for node in paired {
            self.nodes.entry(node.to_owned()).or_default();
        }

        let mut samples: Vec<_> = self
            .nodes
            .iter_mut()
            .map(|(id, reach)| Sample {
                id,
                reach,
                answer: None,
            })
            .collect();

        probe_batch(&mut samples, |sample| {
            sample.answer =
                sample
                    .reach
                    .saved
                    .targets()
                    .into_iter()
                    .flatten()
                    .find_map(|address| {
                        probe_model(host, sample.id, address, CACHED_TIMEOUT)
                            .map(|reply| (address, reply))
                    });
        });
        let lookup_delay = host.now().saturating_sub(now).as_secs();
        let lookup_time = LookupStamp {
            boot: lookup_time.boot.clone(),
            uptime: lookup_time.uptime.saturating_add(lookup_delay),
            wall: lookup_time.wall.saturating_add(lookup_delay),
        };
        let mut charged: BTreeMap<_, _> = samples
            .iter()
            .map(|sample| (sample.id.clone(), sample.reach.saved.clone()))
            .collect();
        let due: Vec<_> = samples
            .iter_mut()
            .filter(|s| {
                s.answer.is_none()
                    && s.reach
                        .saved
                        .last_lookup
                        .as_ref()
                        .is_none_or(|last| lookup_time.allows_lookup(last))
            })
            .map(|s| {
                let mut next = s.reach.saved.clone();
                next.last_lookup = Some(lookup_time.clone());
                charged.insert(s.id.to_owned(), next);
                s.id.as_str()
            })
            .collect();

        // Persist the lookup charge before any discovery, including lookups interrupted by exit.
        let mut persisted = before;
        let mut checkpoint_error = None;
        if !due.is_empty() {
            match save_checkpoint(store, &charged) {
                Ok(()) => {
                    let candidates = host.resolve(&due, RESOLVE_TIMEOUT);
                    persisted = charged;
                    self.checkpoint_dirty = false;
                    for sample in &mut samples {
                        if let Some(saved) = persisted.get(sample.id.as_str()) {
                            sample.reach.saved.last_lookup = saved.last_lookup.clone();
                        }
                    }
                    probe_batch(&mut samples, |sample| {
                        if sample.answer.is_some() {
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
                            sample.answer = sample
                                .reach
                                .saved
                                .candidates
                                .into_iter()
                                .flatten()
                                .filter(|&address| !tried.contains(&Some(address)))
                                .find_map(|address| {
                                    probe_model(host, sample.id, address, MODEL_TIMEOUT)
                                        .map(|reply| (address, reply))
                                });
                        }
                    });
                }
                Err(error) => checkpoint_error = Some(error),
            }
        }

        for sample in samples {
            sample.reach.record(sample.answer);
        }
        let after = self.checkpoint();
        self.checkpoint_dirty |= after != persisted;
        if let Some(error) = checkpoint_error {
            return Err(error);
        }
        if self.checkpoint_dirty {
            save_checkpoint(store, &after)?;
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

fn save_checkpoint(
    store: &mut Store,
    snapshot: &BTreeMap<String, ReachCheckpoint>,
) -> io::Result<()> {
    let json = serde_json::to_string(snapshot)?;
    if json.len() > MAX_CHECKPOINT_BYTES {
        return Err(io::Error::other("fleet reach checkpoint too large"));
    }
    store.save_fleet_reach(&json)
}

struct Sample<'a> {
    id: &'a String,
    reach: &'a mut NodeReach,
    answer: Option<(SocketAddr, ModelAnswer)>,
}

fn probe_batch(samples: &mut [Sample<'_>], probe: impl Fn(&mut Sample<'_>) + Sync) {
    // At 50 peers there are four waves per phase. Two cached attempts per peer,
    // a shared lookup, and two new attempts take up to 54 seconds of I/O.
    for wave in samples.chunks_mut(PROBE_WORKERS) {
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

    #[derive(Clone, Copy)]
    enum Peer {
        Verified,
        Legacy,
        Advisory(&'static str),
    }

    struct SlowWave {
        peers: usize,
        arrived: Mutex<usize>,
        ready: Condvar,
    }

    impl SlowWave {
        fn timeout(&self, clock: &AtomicU64, timeout: Duration) {
            let mut arrived = self.arrived.lock().unwrap();
            *arrived += 1;
            if *arrived == self.peers {
                clock.fetch_add(timeout.as_millis() as u64, Ordering::Relaxed);
                self.ready.notify_all();
            } else {
                let (_arrived, result) = self
                    .ready
                    .wait_timeout_while(arrived, Duration::from_secs(2), |count| {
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
        lookups: Mutex<Vec<(u64, Vec<String>)>>,
        reads: Mutex<Vec<(u64, SocketAddr, String)>>,
        metrics: Option<&'static str>,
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
        }

        fn resolve(&self, nodes: &[&str], timeout: Duration) -> BTreeMap<String, Vec<SocketAddr>> {
            assert_eq!(timeout, RESOLVE_TIMEOUT);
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
            if !self.slow_waves.is_empty() {
                let wave = usize::from(address.port() - 8100) / PROBE_WORKERS;
                self.slow_waves[wave].timeout(&self.clock, timeout);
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
            let response = HttpResponse {
                status: 200,
                body: body.into(),
                elapsed: Duration::ZERO,
            };
            Ok(match peer {
                Peer::Verified => ProbeReply::Authenticated(response),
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
            &["node-a.json", "node-b.json", "unpaired.json"],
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
}
