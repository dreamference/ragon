//! The primary's health pull (specs/DREAMFERENCE_NODE_HEALTH.md §1 N1, §2).
//!
//! Every paired node is asked over its pairing's ssh key for `monitor-status`, and for nothing else.
//! The schedule is one state machine on a clock the caller supplies. A pull is a child process that
//! is polled, never waited for, and nodes whose last pull hung share a few slots of their own, so
//! they cannot use up the others'.

use crate::fleet::{LookupClock, LookupStamp, WatchedPairings, health_inventory};
use crate::health::{MAX_SNAPSHOT_BYTES, Snapshot};
use crate::health_state::Watch;
use crate::host::{Host, RealHost};
use crate::repair::take_lock;
use crate::repair_run::home_store;
use crate::store::Store;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

/// The whole request. The node's forced command refuses any other spelling.
pub const REQUEST: &str = "monitor-status";
/// Held by the one monitor of an installation that asks and judges the other nodes.
const LOCK_FILE: &str = "health.lock";
/// A few nodes are asked every 20 s and a large fleet every 30 s: the service has 5 % of one CPU.
const INTERVAL: Duration = Duration::from_secs(20);
const LARGE_FLEET_INTERVAL: Duration = Duration::from_secs(30);
const LARGE_FLEET: usize = 16;
const PULL_TIMEOUT: Duration = Duration::from_secs(10);
const ROUTES_TIMEOUT: Duration = Duration::from_secs(10);
/// How often a node that does not answer has its ssh options read again.
const ROUTES_RETRY: Duration = Duration::from_secs(300);
/// Children at once. The unit's memory and task limits count them.
const MAX_PULLS: usize = 4;
/// Of those, the most for nodes whose last pull did not end.
const MAX_HUNG_PULLS: usize = 2;
const POLL: Duration = Duration::from_millis(100);
pub(crate) const INVENTORY_INTERVAL: Duration = Duration::from_secs(5);
const MAX_NODES: usize = 50;
const MAX_HOSTS: usize = 4;
const MAX_CHECKPOINT_BYTES: usize = 32 * 1024;
const STORE_WAIT: Duration = Duration::from_secs(1);

/// `serve-job`'s exit codes, and ssh's own for a connection that failed.
const EXIT_NO_REPORT: i32 = 1;
const EXIT_REFUSED: i32 = 2;
const EXIT_SSH: i32 = 255;
/// How a node's refusal begins, as in dreamference/node/node_refusal.py. A Windows node whose sshd
/// starts PowerShell answers with 1 for every program that failed: only the words tell then.
const REFUSALS: [&str; 2] = [
    "ragon-admin node serve-job: this key may only ask for Ragon node operations ",
    "ragon node serve-job: this key may only ask for Ragon node operations ",
];
/// How much of a child's standard error is kept.
const MAX_ERROR_BYTES: usize = 16 * 1024;

const ROUTES_PROGRAM: &str = "import json,sys; from dreamference.node.node_pairing import NodePairing; print(json.dumps(NodePairing.monitor_ssh_routes(sys.argv[2:], lookup=sys.argv[1] == 'lookup')))";

pub struct JobOutput {
    /// None when a signal ended the child.
    pub code: Option<i32>,
    pub stdout: String,
    /// The beginning of its standard error.
    pub stderr: String,
}

impl JobOutput {
    fn refused(&self) -> bool {
        self.code == Some(EXIT_REFUSED)
            || self.code == Some(EXIT_NO_REPORT)
                && self
                    .stderr
                    .lines()
                    .any(|line| REFUSALS.iter().any(|words| line.starts_with(words)))
    }
}

/// A started child process. No method may block.
pub trait Job {
    fn poll(&mut self) -> io::Result<Option<JobOutput>>;
    fn kill(&mut self);
    /// Whether the killed child is gone.
    fn try_reap(&mut self) -> bool;
}

pub trait PullHost {
    /// Runs `ssh` with these arguments.
    fn start_pull(&self, node: &str, args: &[String]) -> io::Result<Box<dyn Job>>;
    /// Asks the pairing for the nodes' ssh options and, with `lookup`, where they are now. Prints a
    /// JSON object of `Route`s by node.
    fn start_routes(&self, nodes: &[String], lookup: bool) -> io::Result<Box<dyn Job>>;
}

/// How to reach one node: the pairing's own ssh options, which pin the node's host key.
#[derive(Clone, Debug, Deserialize)]
struct Route {
    options: Vec<String>,
    user: String,
    #[serde(default)]
    hosts: Vec<String>,
}

/// Why a node has no fresh snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Miss {
    /// No address or ssh options are known.
    NoRoute,
    /// ssh could not connect or log in.
    Connection,
    /// The pull did not end in time and was stopped.
    TimedOut,
    /// The connection ended before the node's answer was complete.
    Interrupted,
    /// The answer is not a snapshot.
    Invalid,
    /// The node answers but sent the snapshot it sent before: its reporter stands still.
    NotAdvanced,
    /// The node answers and has no snapshot: reporting is off there, or has never run.
    NoReport,
    /// The node's version does not know the request.
    Unsupported,
}

#[derive(Default)]
struct Node {
    route: Option<Route>,
    hosts: Vec<String>,
    host: usize,
    due: Duration,
    routes_due: Duration,
    needs_routes: bool,
    last_lookup: Option<LookupStamp>,
    seen: Option<(String, u64)>,
    snapshot: Option<Snapshot>,
    received: Option<Duration>,
    miss: Option<Miss>,
    misses: u32,
}

impl Node {
    fn hung(&self) -> bool {
        self.miss == Some(Miss::TimedOut)
    }

    fn missed(&mut self, miss: Miss) {
        self.miss = Some(miss);
        self.misses = self.misses.saturating_add(1);
        if matches!(miss, Miss::NoRoute | Miss::Connection | Miss::TimedOut) {
            self.host = self.host.wrapping_add(1);
            self.needs_routes = true;
        }
    }

    fn answered(&mut self, now: Duration, output: io::Result<JobOutput>) {
        let output = match output {
            Ok(output) => output,
            Err(_) => return self.missed(Miss::Invalid),
        };
        match output.code {
            Some(0) => {}
            _ if output.refused() => return self.missed(Miss::Unsupported),
            Some(EXIT_NO_REPORT) => return self.missed(Miss::NoReport),
            Some(EXIT_SSH) if output.stdout.is_empty() => return self.missed(Miss::Connection),
            _ => return self.missed(Miss::Interrupted),
        }
        self.needs_routes = false;
        let Ok(snapshot) = Snapshot::parse(output.stdout.trim_end()) else {
            return self.missed(Miss::Invalid);
        };
        if !snapshot.is_newer_than(self.seen.as_ref()) {
            return self.missed(Miss::NotAdvanced);
        }
        self.seen = snapshot.position.clone();
        self.snapshot = Some(snapshot);
        self.received = Some(now);
        self.miss = None;
        self.misses = 0;
    }
}

/// The primary's view of one node.
#[derive(Clone, Copy, Debug)]
pub struct NodeHealth<'a> {
    /// The last whole snapshot, kept through later misses.
    pub snapshot: Option<&'a Snapshot>,
    /// When it arrived, on the primary's clock.
    pub received: Option<Duration>,
    /// Why the latest pull gave none; None after a fresh one and before the first.
    pub miss: Option<Miss>,
    /// Pulls in a row without a fresh snapshot.
    pub misses: u32,
}

/// What survives a restart: where a node was, when it was last looked for, and what it last sent.
#[derive(Default, Deserialize, Serialize)]
struct Saved {
    hosts: Vec<String>,
    last_lookup: Option<LookupStamp>,
    seen: Option<(String, u64)>,
}

/// The nodes to ask, and where the address comes from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HealthInventory {
    pub pairings: WatchedPairings,
    /// The fleet monitor runs too. It owns the one LAN lookup a node may cost per hour, so the
    /// addresses are taken from its checkpoint and no lookup is made here.
    pub fleet: bool,
}

struct Running {
    job: Box<dyn Job>,
    deadline: Duration,
}

#[derive(Default)]
pub struct HealthPuller {
    nodes: BTreeMap<String, Node>,
    pulls: BTreeMap<String, Running>,
    routes: Option<(Vec<String>, Running)>,
    /// Killed children that have not ended yet. They keep a slot of the hung nodes.
    reaping: Vec<Box<dyn Job>>,
    fleet: bool,
    restored: bool,
    dirty: bool,
}

/// An address as the pairing gives it: numeric, with an IPv6 zone at most.
fn plain_host(host: &str) -> bool {
    host.len() <= 80
        && host.starts_with(|c: char| c.is_ascii_hexdigit() || c == ':')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'%' | b'-' | b'_'))
}

/// The arguments of one pull. The options placed first win over the user's own ssh settings.
fn ssh_args(route: &Route, host: &str) -> Vec<String> {
    let mut args = vec!["-n".to_owned(), "-T".to_owned()];
    for option in [
        "ConnectTimeout=5",
        "ControlMaster=no",
        "ControlPath=none",
        "ClearAllForwardings=yes",
        "PermitLocalCommand=no",
    ] {
        args.extend(["-o".to_owned(), option.to_owned()]);
    }
    args.extend(route.options.iter().cloned());
    args.extend([
        "--".to_owned(),
        format!("{}@{host}", route.user),
        REQUEST.to_owned(),
    ]);
    args
}

impl HealthPuller {
    pub fn node(&self, node: &str) -> Option<NodeHealth<'_>> {
        self.nodes.get(node).map(|n| NodeHealth {
            snapshot: n.snapshot.as_ref(),
            received: n.received,
            miss: n.miss,
            misses: n.misses,
        })
    }

    pub fn nodes(&self) -> impl Iterator<Item = (&str, NodeHealth<'_>)> {
        let ids = self.nodes.keys().map(String::as_str);
        ids.filter_map(|id| Some((id, self.node(id)?)))
    }

    /// Applies the switch and the pairings as they stand now. None stops everything: the feature is
    /// off or this node is not the primary.
    pub fn set_inventory(&mut self, inventory: Option<&HealthInventory>, store: Option<&Store>) {
        let Some(inventory) = inventory else {
            for (_, running) in std::mem::take(&mut self.pulls) {
                self.stop(running.job);
            }
            if let Some((_, running)) = self.routes.take() {
                self.stop(running.job);
            }
            self.nodes.clear();
            self.restored = false;
            self.dirty = false;
            return;
        };
        self.fleet = inventory.fleet;
        // An unreadable pairing folder says nothing about who is paired.
        if !inventory.pairings.complete() {
            return;
        }
        let mut wanted: BTreeSet<&str> = BTreeSet::new();
        let known = inventory
            .pairings
            .retained
            .iter()
            .filter(|id| self.nodes.contains_key(*id));
        for id in known.chain(&inventory.pairings.active) {
            if wanted.len() < MAX_NODES {
                wanted.insert(id);
            }
        }
        self.nodes.retain(|id, _| wanted.contains(id.as_str()));
        for id in wanted {
            self.nodes.entry(id.to_owned()).or_insert_with(|| Node {
                needs_routes: true,
                ..Node::default()
            });
        }
        let gone: Vec<String> = self
            .pulls
            .keys()
            .filter(|id| !self.nodes.contains_key(*id))
            .cloned()
            .collect();
        for id in gone {
            if let Some(running) = self.pulls.remove(&id) {
                self.stop(running.job);
            }
        }
        if let Some(store) = store {
            if !self.restored {
                self.restored = true;
                self.restore(store);
            }
            if self.fleet {
                self.take_fleet_hosts(store);
            }
        }
    }

    /// A checkpoint that cannot be read costs one lookup, never the pulls.
    fn restore(&mut self, store: &Store) {
        let saved = store
            .load_health_pull(MAX_CHECKPOINT_BYTES as i64)
            .and_then(|text| match text {
                Some(text) => Ok(serde_json::from_str::<BTreeMap<String, Saved>>(&text)?),
                None => Ok(BTreeMap::new()),
            })
            .unwrap_or_else(|error| {
                eprintln!("cannot load the health pull checkpoint: {error}");
                BTreeMap::new()
            });
        for (id, saved) in saved {
            if let Some(node) = self.nodes.get_mut(&id) {
                node.hosts = saved.hosts;
                node.hosts.retain(|host| plain_host(host));
                node.hosts.truncate(MAX_HOSTS);
                node.last_lookup = saved.last_lookup;
                node.seen = saved.seen;
            }
        }
    }

    fn take_fleet_hosts(&mut self, store: &Store) {
        let Ok(known) = crate::fleet::known_hosts(store) else {
            return;
        };
        for (id, hosts) in known {
            if let Some(node) = self.nodes.get_mut(&id)
                && !hosts.is_empty()
                && hosts != node.hosts
            {
                node.hosts = hosts;
                node.host = 0;
                self.dirty = true;
            }
        }
    }

    fn save(&self, store: &mut Store) -> io::Result<()> {
        let saved: BTreeMap<&str, Saved> = self
            .nodes
            .iter()
            .map(|(id, node)| {
                let saved = Saved {
                    hosts: node.hosts.clone(),
                    last_lookup: node.last_lookup.clone(),
                    seen: node.seen.clone(),
                };
                (id.as_str(), saved)
            })
            .collect();
        let text = serde_json::to_string(&saved)?;
        if text.len() > MAX_CHECKPOINT_BYTES {
            return Err(io::Error::other("health pull checkpoint too large"));
        }
        store.save_health_pull(&text, STORE_WAIT)
    }

    fn stop(&mut self, mut job: Box<dyn Job>) {
        job.kill();
        if !job.try_reap() {
            self.reaping.push(job);
        }
    }

    /// Does what is due at `now` and returns when to call again. It never waits for a node.
    pub fn step(
        &mut self,
        now: Duration,
        lookup_time: &LookupStamp,
        host: &dyn PullHost,
        mut store: Option<&mut Store>,
    ) -> Duration {
        self.reaping.retain_mut(|job| !job.try_reap());
        self.finish_pulls(now);
        self.finish_routes(now);
        self.start_routes(now, lookup_time, host, store.as_deref_mut());
        self.start_pulls(now, host);
        if self.dirty
            && let Some(store) = store
        {
            // Lost only over a restart, so a failed write waits for the next change.
            self.dirty = false;
            if let Err(error) = self.save(store) {
                eprintln!("health pull checkpoint not stored: {error}");
            }
        }
        if !self.pulls.is_empty() || self.routes.is_some() || !self.reaping.is_empty() {
            return now + POLL;
        }
        self.nodes
            .values()
            .map(|node| node.due)
            .min()
            .unwrap_or(now + INTERVAL)
            .max(now + POLL)
    }

    fn finish_pulls(&mut self, now: Duration) {
        let ids: Vec<String> = self.pulls.keys().cloned().collect();
        for id in ids {
            let Some(running) = self.pulls.get_mut(&id) else {
                continue;
            };
            let result = running.job.poll().transpose();
            if result.is_none() && now < running.deadline {
                continue;
            }
            let failed = !matches!(result, Some(Ok(_)));
            if let Some(node) = self.nodes.get_mut(&id) {
                match result {
                    Some(output) => node.answered(now, output),
                    None => node.missed(Miss::TimedOut),
                }
                self.dirty |= node.miss.is_none();
            }
            if let Some(running) = self.pulls.remove(&id)
                && failed
            {
                self.stop(running.job);
            }
        }
    }

    fn finish_routes(&mut self, now: Duration) {
        let Some((_, running)) = &mut self.routes else {
            return;
        };
        let result = running.job.poll().transpose();
        if result.is_none() && now < running.deadline {
            return;
        }
        let Some((ids, running)) = self.routes.take() else {
            return;
        };
        let mut found = match result {
            Some(Ok(output)) => (output.code == Some(0))
                .then(|| serde_json::from_str::<BTreeMap<String, Route>>(&output.stdout).ok())
                .flatten()
                .unwrap_or_default(),
            _ => {
                self.stop(running.job);
                BTreeMap::new()
            }
        };
        for id in ids {
            let Some(node) = self.nodes.get_mut(&id) else {
                continue;
            };
            if let Some(mut route) = found.remove(&id) {
                let mut hosts = std::mem::take(&mut route.hosts);
                hosts.retain(|host| plain_host(host));
                hosts.truncate(MAX_HOSTS);
                if !hosts.is_empty() && hosts != node.hosts {
                    node.hosts = hosts;
                    node.host = 0;
                    self.dirty = true;
                }
                node.route = Some(route);
            }
        }
    }

    /// One child reads the options of every node that needs them.
    fn start_routes(
        &mut self,
        now: Duration,
        lookup_time: &LookupStamp,
        host: &dyn PullHost,
        store: Option<&mut Store>,
    ) {
        if self.routes.is_some() {
            return;
        }
        let mut ids: Vec<String> = self
            .nodes
            .iter()
            .filter(|(_, node)| node.needs_routes && now >= node.routes_due)
            .map(|(id, _)| id.clone())
            .collect();
        if ids.is_empty() {
            return;
        }
        // A node whose address is known but not yet tried needs its options only.
        let may_look = |node: &Node| {
            !self.fleet
                && (node.hosts.is_empty() || node.miss.is_some())
                && node
                    .last_lookup
                    .as_ref()
                    .is_none_or(|last| lookup_time.allows_lookup(last))
        };
        let looked: Vec<String> = ids
            .iter()
            .filter(|id| self.nodes.get(*id).is_some_and(may_look))
            .cloned()
            .collect();
        let mut lookup = false;
        if !looked.is_empty()
            && let Some(store) = store
        {
            // The charge is stored before the lookup, so a crash cannot repeat it.
            let mut before = Vec::new();
            for id in &looked {
                if let Some(node) = self.nodes.get_mut(id) {
                    before.push(node.last_lookup.replace(lookup_time.clone()));
                }
            }
            match self.save(store) {
                Ok(()) => {
                    lookup = true;
                    ids = looked;
                }
                Err(error) => {
                    eprintln!("health pull lookup put off: {error}");
                    for (id, last) in looked.iter().zip(before) {
                        if let Some(node) = self.nodes.get_mut(id) {
                            node.last_lookup = last;
                        }
                    }
                }
            }
        }
        for id in &ids {
            if let Some(node) = self.nodes.get_mut(id) {
                node.needs_routes = false;
                node.routes_due = now + ROUTES_RETRY;
            }
        }
        match host.start_routes(&ids, lookup) {
            Ok(job) => {
                self.routes = Some((
                    ids,
                    Running {
                        job,
                        deadline: now + ROUTES_TIMEOUT,
                    },
                ))
            }
            Err(error) => eprintln!("cannot read the nodes' ssh options: {error}"),
        }
    }

    fn start_pulls(&mut self, now: Duration, host: &dyn PullHost) {
        let interval = if self.nodes.len() > LARGE_FLEET {
            LARGE_FLEET_INTERVAL
        } else {
            INTERVAL
        };
        let resolving: BTreeSet<&str> = self
            .routes
            .iter()
            .flat_map(|(ids, _)| ids.iter().map(String::as_str))
            .collect();
        let mut due: Vec<(bool, Duration, String)> = self
            .nodes
            .iter()
            .filter(|(id, node)| {
                let waits_for_route = node.route.is_none()
                    && (resolving.contains(id.as_str())
                        || node.needs_routes && now >= node.routes_due);
                now >= node.due && !self.pulls.contains_key(*id) && !waits_for_route
            })
            .map(|(id, node)| (node.hung(), node.due, id.clone()))
            .collect();
        due.sort();
        let mut hung = self.reaping.len()
            + self
                .pulls
                .keys()
                .filter(|id| self.nodes.get(*id).is_some_and(Node::hung))
                .count();
        let mut running = self.reaping.len() + self.pulls.len();
        for (was_hung, _, id) in due {
            if running >= MAX_PULLS || was_hung && hung >= MAX_HUNG_PULLS {
                continue;
            }
            let Some(node) = self.nodes.get_mut(&id) else {
                continue;
            };
            node.due = now + interval;
            let (Some(route), false) = (&node.route, node.hosts.is_empty()) else {
                node.missed(Miss::NoRoute);
                continue;
            };
            let args = ssh_args(route, &node.hosts[node.host % node.hosts.len()]);
            match host.start_pull(&id, &args) {
                Ok(job) => {
                    running += 1;
                    hung += usize::from(was_hung);
                    self.pulls.insert(
                        id,
                        Running {
                            job,
                            deadline: now + PULL_TIMEOUT,
                        },
                    );
                }
                Err(error) => {
                    eprintln!("cannot start ssh: {error}");
                    node.missed(Miss::Connection);
                }
            }
        }
    }
}

/// The peers' states, their history and their notices. They go with the installation, like the
/// repair notices, and not with the sampler's `--db`: the admins are told from this one store. Of
/// several monitors one asks and judges, so that an incident has one start and is told once.
struct Judge {
    _lock: File,
    dir: PathBuf,
    db: PathBuf,
    store: Option<Store>,
    watch: Watch,
}

impl Judge {
    /// None while another monitor of this installation judges.
    fn take(host: &dyn Host) -> io::Result<Option<Self>> {
        let db = home_store(host).ok_or(io::ErrorKind::NotFound)?;
        let dir = db.parent().ok_or(io::ErrorKind::InvalidInput)?.to_owned();
        std::fs::create_dir_all(&dir)?;
        let lock = match take_lock(&dir.join(LOCK_FILE)) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            lock => lock?,
        };
        Ok(Some(Self {
            _lock: lock,
            dir,
            db,
            store: None,
            watch: Watch::default(),
        }))
    }
}

/// Runs the pull beside the sampler until the process ends. Its checkpoint is in `db`, where the
/// fleet monitor keeps the addresses that it starts from.
pub fn run(host: &RealHost, db: &Path) -> io::Result<()> {
    let start = Instant::now();
    let clock = LookupClock::new(host, Duration::ZERO);
    let children = RealPullHost::new(host);
    let mut puller = HealthPuller::default();
    let mut store = None;
    let mut inventory_due = Duration::ZERO;
    let mut judge: Option<Judge> = None;
    let mut said = String::new();
    loop {
        let now = start.elapsed();
        if now >= inventory_due {
            inventory_due = now + INVENTORY_INTERVAL;
            let mut inventory = health_inventory(host);
            let mut fault = String::new();
            if inventory.is_none() {
                judge = None;
            } else if judge.is_none() {
                judge = Judge::take(host).unwrap_or_else(|error| {
                    fault = format!("the other nodes' health is not judged: {error}");
                    None
                });
            }
            // A lasting fault is said once, not at every round.
            if fault != said && !fault.is_empty() {
                eprintln!("{fault}");
            }
            said = fault;
            let open = |db: &Path| {
                Store::open(db)
                    .inspect_err(|error| eprintln!("health pull has no store: {error}"))
                    .ok()
            };
            if let Some(judge) = &mut judge {
                store = store.or_else(|| open(db));
                judge.store = judge.store.take().or_else(|| open(&judge.db));
            } else {
                inventory = None;
                store = None;
            }
            puller.set_inventory(inventory.as_ref(), store.as_ref());
        }
        let wake = puller.step(now, &clock.stamp(now), &children, store.as_mut());
        if let Some(judge) = &mut judge {
            let at = i64::try_from(host.now_unix()).unwrap_or(i64::MAX);
            let store = judge.store.as_mut();
            judge.watch.observe(at, &puller, host, &judge.dir, store);
        }
        std::thread::sleep(wake.min(inventory_due).saturating_sub(start.elapsed()));
    }
}

struct RealPullHost {
    python: String,
}

impl RealPullHost {
    fn new(host: &RealHost) -> Self {
        let home = host.home().unwrap_or_default();
        Self {
            python: host
                .env("RAGON_MONITOR_PYTHON")
                .unwrap_or_else(|| format!("{home}/.local/share/dreamference/venv/bin/python")),
        }
    }
}

impl PullHost for RealPullHost {
    fn start_pull(&self, _node: &str, args: &[String]) -> io::Result<Box<dyn Job>> {
        let mut command = ragon_safegit::programs::start("ssh").into_program()?;
        Ok(Box::new(ChildJob::start(command.args(args))?))
    }

    fn start_routes(&self, nodes: &[String], lookup: bool) -> io::Result<Box<dyn Job>> {
        let mode = if lookup { "lookup" } else { "known" };
        let mut command = ragon_safegit::programs::given(&self.python)?.into_program()?;
        command.args(["-c", ROUTES_PROGRAM, mode]).args(nodes);
        Ok(Box::new(ChildJob::start(&mut command)?))
    }
}

/// A child whose output is read without blocking, up to the snapshot's size cap.
struct ChildJob {
    child: Child,
    output: Output,
    errors: Errors,
}

impl ChildJob {
    fn start(command: &mut Command) -> io::Result<Self> {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let no_pipe = || io::Error::other("the child has no output pipe");
        let output = child.stdout.take().ok_or_else(no_pipe);
        let errors = child.stderr.take().ok_or_else(no_pipe);
        match (output.and_then(Output::new), errors.and_then(Errors::new)) {
            (Ok(output), Ok(errors)) => Ok(Self {
                child,
                output,
                errors,
            }),
            (Err(error), _) | (_, Err(error)) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(error)
            }
        }
    }
}

impl Job for ChildJob {
    fn poll(&mut self) -> io::Result<Option<JobOutput>> {
        // Read at every poll: a child that waits for room in this pipe never ends.
        self.errors.read();
        if !self.output.finished()? {
            return Ok(None);
        }
        let Some(status) = self.child.try_wait()? else {
            return Ok(None);
        };
        if !self.errors.drained() {
            return Ok(None);
        }
        let stdout = String::from_utf8(self.output.take()).map_err(io::Error::other)?;
        Ok(Some(JobOutput {
            code: status.code(),
            stdout,
            stderr: String::from_utf8_lossy(&self.errors.take()).into_owned(),
        }))
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
    }

    fn try_reap(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
}

#[cfg(unix)]
fn never_block(pipe: &impl std::os::fd::AsRawFd) -> io::Result<()> {
    // SAFETY: the descriptor belongs to `pipe`, which outlives the call.
    if unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(unix)]
struct Output {
    pipe: ChildStdout,
    bytes: Vec<u8>,
}

#[cfg(unix)]
impl Output {
    fn new(pipe: ChildStdout) -> io::Result<Self> {
        never_block(&pipe)?;
        Ok(Self {
            pipe,
            bytes: Vec::new(),
        })
    }

    fn finished(&mut self) -> io::Result<bool> {
        let mut buffer = [0; 8192];
        loop {
            match self.pipe.read(&mut buffer) {
                Ok(0) => return Ok(true),
                Ok(n) if self.bytes.len() + n > MAX_SNAPSHOT_BYTES + 1 => {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Ok(n) => self.bytes.extend_from_slice(&buffer[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) => return Err(e),
            }
        }
    }

    fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bytes)
    }
}

#[cfg(not(unix))]
struct Output {
    reader: Option<std::thread::JoinHandle<io::Result<Vec<u8>>>>,
    bytes: Vec<u8>,
}

#[cfg(not(unix))]
impl Output {
    fn new(pipe: ChildStdout) -> io::Result<Self> {
        let reader = std::thread::Builder::new().spawn(move || {
            let mut bytes = Vec::new();
            pipe.take(MAX_SNAPSHOT_BYTES as u64 + 2)
                .read_to_end(&mut bytes)?;
            Ok(bytes)
        })?;
        Ok(Self {
            reader: Some(reader),
            bytes: Vec::new(),
        })
    }

    fn finished(&mut self) -> io::Result<bool> {
        if self
            .reader
            .as_ref()
            .is_some_and(|reader| !reader.is_finished())
        {
            return Ok(false);
        }
        if let Some(reader) = self.reader.take() {
            self.bytes = reader
                .join()
                .map_err(|_| io::Error::other("the reader failed"))??;
        }
        if self.bytes.len() > MAX_SNAPSHOT_BYTES + 1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(true)
    }

    fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bytes)
    }
}

/// The beginning of a child's standard error. The rest is read too and dropped.
#[cfg(unix)]
struct Errors {
    pipe: ChildStderr,
    bytes: Vec<u8>,
}

#[cfg(unix)]
impl Errors {
    fn new(pipe: ChildStderr) -> io::Result<Self> {
        never_block(&pipe)?;
        Ok(Self {
            pipe,
            bytes: Vec::new(),
        })
    }

    /// Asked once the child has ended.
    fn drained(&mut self) -> bool {
        self.read()
    }

    /// Reads what is there. Whether all that an ended child wrote is read: always, since a pipe
    /// holds less than one call reads. The pipe's end is not awaited, for a process that the child
    /// left behind may keep it open.
    fn read(&mut self) -> bool {
        let mut buffer = [0; 8192];
        for _ in 0..16 {
            match self.pipe.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    let room = MAX_ERROR_BYTES - self.bytes.len();
                    self.bytes.extend_from_slice(&buffer[..n.min(room)]);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        true
    }

    fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bytes)
    }
}

#[cfg(not(unix))]
type Errors = ThreadedErrors;

/// The reader of standard error where a pipe cannot be read without blocking. Built for tests
/// everywhere, so that it is run where the tests run.
#[cfg(any(not(unix), test))]
struct ThreadedErrors {
    bytes: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    reader: std::thread::JoinHandle<()>,
    ended: Option<Instant>,
}

/// How long after its end a child's standard error is still read, for a process that it left
/// behind may keep the pipe open.
#[cfg(any(not(unix), test))]
const ERRORS_AFTER_EXIT: Duration = Duration::from_millis(500);

#[cfg(any(not(unix), test))]
impl ThreadedErrors {
    fn new(mut pipe: ChildStderr) -> io::Result<Self> {
        let bytes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let kept = std::sync::Arc::downgrade(&bytes);
        let reader = std::thread::Builder::new().spawn(move || {
            let mut buffer = [0; 8192];
            loop {
                match pipe.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => {
                        // Nobody waits for the words any more: the pipe is closed.
                        let Some(bytes) = kept.upgrade() else { break };
                        let Ok(mut bytes) = bytes.lock() else { break };
                        let room = MAX_ERROR_BYTES - bytes.len();
                        bytes.extend_from_slice(&buffer[..n.min(room)]);
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    // What cannot be read is a refusal that is not recognised, never a failed pull.
                    Err(_) => break,
                }
            }
        })?;
        Ok(Self {
            bytes,
            reader,
            ended: None,
        })
    }

    /// Nothing to do: the thread reads all the time.
    fn read(&mut self) {}

    /// Asked once the child has ended: whether what it wrote is read.
    fn drained(&mut self) -> bool {
        self.reader.is_finished()
            || self.ended.get_or_insert_with(Instant::now).elapsed() >= ERRORS_AFTER_EXIT
    }

    fn take(&mut self) -> Vec<u8> {
        self.bytes
            .lock()
            .map(|mut bytes| std::mem::take(&mut *bytes))
            .unwrap_or_default()
    }
}

#[cfg(test)]
#[path = "health_pull_tests.rs"]
mod tests;
