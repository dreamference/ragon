//! The primary's judgement of each node over time (specs/DREAMFERENCE_NODE_HEALTH.md N9, N10): one
//! state with one reason, and at most one open incident per node. Time is always a parameter.

use crate::health_history::{History, Row};
use crate::health_pull::{HealthPuller, Miss, NodeHealth};
use crate::health_rules::{FLOORS, Finding, Health, Speed, Topic, verdict};
use crate::host::Host;
use crate::store::Store;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::time::Duration;

/// Missed rounds in a row until a node's state is unknown.
const UNKNOWN_AFTER: u32 = 2;
/// Good rounds in a row until a node is healthy again.
const HEALTHY_AFTER: u32 = 2;
/// An incident ends when the node has been healthy this long; until then a relapse belongs to it.
pub const RECOVERY_SECS: i64 = 600;
/// A state older than this is not told: nobody is watching.
pub const FRESH_SECS: i64 = 120;
/// Other findings kept beside the one reason.
const MAX_OTHERS: usize = 8;
const MAX_REASON_CHARS: usize = 200;
const SAVE_SECS: i64 = 5;
const REFRESH_SECS: i64 = 30;
const RELEASE_SECS: i64 = 300;

/// What the primary shows of one node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NodeState {
    pub health: Health,
    /// Since when, in Unix seconds.
    pub since: i64,
    /// The reading is old: the last round brought no fresh report.
    pub stale: bool,
    pub reason: String,
    pub next_step: String,
    /// The other findings, worst first.
    pub others: Vec<Finding>,
    /// What this node's reports do not let the primary judge.
    pub not_evaluated: Vec<String>,
    pub incident: Option<Incident>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Incident {
    /// When it began, in Unix seconds. One node has no two at once, so this is also its name.
    pub opened: i64,
    /// The worst finding so far.
    pub finding: Finding,
    /// The quiet hours do not hold it back.
    pub urgent: bool,
    /// Since when the node is healthy again.
    pub healthy_since: Option<i64>,
    pub ended: Option<i64>,
}

/// The state of one node and what decides its next change.
#[derive(Debug, Default)]
struct Machine {
    /// The last round seen, by the arrival of its report and the misses after it.
    round: Option<(Option<Duration>, u32)>,
    good: u32,
    speed: Speed,
    state: Option<NodeState>,
}

fn missed(miss: Option<Miss>) -> &'static str {
    match miss {
        Some(Miss::NoRoute) => "the primary has no address of the node",
        Some(Miss::Connection) | None => "the node does not answer",
        Some(Miss::TimedOut) => "the node did not answer in time",
        Some(Miss::Interrupted) => "the connection to the node broke off",
        Some(Miss::Invalid) => "the node's report cannot be read",
        Some(Miss::NotAdvanced) => "the node answers, but its monitor stands still",
        Some(Miss::NoReport) => "the node does not report its health",
        Some(Miss::Unsupported) => "the node's Ragon does not support health reporting",
    }
}

impl Machine {
    /// Takes the pull's view of the node. False when it is the round already seen.
    fn observe(
        &mut self,
        node: NodeHealth<'_>,
        at: i64,
        floors: &[(&str, f64)],
        release: Option<&str>,
    ) -> bool {
        let round = (node.received, node.misses);
        if round == (None, 0) || self.round.replace(round) == Some(round) {
            return false;
        }
        match node.snapshot.filter(|_| node.misses == 0) {
            Some(snapshot) => {
                self.speed.observe(snapshot, floors);
                let verdict = verdict(snapshot, self.speed.finding(), release);
                let mut not_evaluated = verdict.not_evaluated;
                if !self.speed.evaluated {
                    not_evaluated.push("speed".into());
                }
                self.fresh(verdict.findings, not_evaluated, at);
            }
            None => self.miss(node.miss, node.misses, at),
        }
        self.settle(at);
        true
    }

    fn miss(&mut self, miss: Option<Miss>, misses: u32, at: i64) {
        self.good = 0;
        self.speed.missed();
        if misses < UNKNOWN_AFTER {
            if let Some(state) = &mut self.state {
                state.stale = true;
            }
            return;
        }
        let finding = Finding::new(Health::Unknown, Topic::Reach, "node", missed(miss));
        // A node that never was asked to report is not ill.
        let ill = !matches!(miss, Some(Miss::NoReport | Miss::Unsupported));
        self.show(vec![finding], at, ill);
        if let Some(state) = &mut self.state {
            state.stale = true;
            state.not_evaluated.clear();
        }
    }

    fn fresh(&mut self, findings: Vec<Finding>, not_evaluated: Vec<String>, at: i64) {
        self.good = if findings.is_empty() {
            self.good.saturating_add(1)
        } else {
            0
        };
        if !findings.is_empty() || self.good >= HEALTHY_AFTER {
            // A report that leaves something out is no sign of a fault.
            let ill = findings.iter().any(|f| f.health > Health::Unknown);
            self.show(findings, at, ill);
        } else if self.state.is_none() {
            let reason = "the node has reported once so far";
            let finding = Finding::new(Health::Unknown, Topic::Reach, "node", reason);
            self.show(vec![finding], at, false);
        }
        if let Some(state) = &mut self.state {
            state.stale = false;
            state.not_evaluated = not_evaluated;
            state.not_evaluated.sort();
        }
    }

    /// Shows the first finding, or healthy without one. `ill` opens an incident for a finding.
    fn show(&mut self, mut findings: Vec<Finding>, at: i64, ill: bool) {
        for finding in &mut findings {
            finding.reason = finding.reason.chars().take(MAX_REASON_CHARS).collect();
        }
        let before = self.state.take();
        let first = (!findings.is_empty()).then(|| findings.remove(0));
        findings.truncate(MAX_OTHERS);
        let health = first.as_ref().map_or(Health::Healthy, |f| f.health);
        let mut incident = before.as_ref().and_then(|state| state.incident.clone());
        if let Some(finding) = first.as_ref().filter(|_| ill) {
            match incident.as_mut().filter(|open| open.ended.is_none()) {
                Some(open) => {
                    // What made it urgent is what is told.
                    let escalates = finding.urgent() && !open.urgent;
                    if escalates || finding.is_worse_than(&open.finding) {
                        open.finding = finding.clone();
                    }
                    open.urgent |= escalates;
                }
                None => {
                    incident = Some(Incident {
                        opened: at,
                        finding: finding.clone(),
                        urgent: finding.urgent(),
                        healthy_since: None,
                        ended: None,
                    })
                }
            }
        }
        self.state = Some(NodeState {
            health,
            since: match before {
                Some(state) if state.health == health => state.since,
                _ => at,
            },
            stale: false,
            reason: first.as_ref().map(|f| f.reason.clone()).unwrap_or_default(),
            next_step: first.map_or("", |f| f.topic.next_step()).into(),
            others: findings,
            not_evaluated: Vec::new(),
            incident,
        });
    }

    fn settle(&mut self, at: i64) {
        let Some(state) = &mut self.state else {
            return;
        };
        let healthy = state.health == Health::Healthy;
        let Some(open) = state.incident.as_mut().filter(|i| i.ended.is_none()) else {
            return;
        };
        if !healthy {
            open.healthy_since = None;
        } else {
            let since = *open.healthy_since.get_or_insert(at);
            // A stale reading does not say that the node stayed healthy.
            if !state.stale && at - since >= RECOVERY_SECS {
                open.ended = Some(since);
            }
        }
    }
}

/// Judges every node of the pull. It exists only while the feature is on, on the primary.
#[derive(Default)]
pub struct Watch {
    machines: BTreeMap<String, Machine>,
    restored: bool,
    release: Option<String>,
    release_due: i64,
    rows: Vec<Row>,
    changed: bool,
    saved: i64,
    history: Option<History>,
    said: String,
}

impl Watch {
    pub fn state(&self, node: &str) -> Option<&NodeState> {
        self.machines.get(node)?.state.as_ref()
    }

    /// Takes the rounds that ended since the last call and stores what they changed.
    pub fn observe(
        &mut self,
        at: i64,
        puller: &HealthPuller,
        host: &dyn Host,
        dir: &Path,
        store: Option<&mut Store>,
    ) {
        if at >= self.release_due || at < self.release_due - RELEASE_SECS {
            self.release_due = at + RELEASE_SECS;
            self.release = crate::health_identity::product(host);
        }
        let Some(store) = store else {
            // Judged all the same; without a store nothing survives a restart.
            self.judge(at, puller);
            self.rows.clear();
            return;
        };
        if !self.restored {
            self.restored = true;
            match store.load_health_states() {
                Ok(states) => self.restore(states),
                Err(error) => self.say(&format!("cannot load the health states: {error}")),
            }
        }
        self.judge(at, puller);
        let waited = at - self.saved;
        let rests = (0..REFRESH_SECS).contains(&waited);
        let due = !rests || self.changed && waited >= SAVE_SECS;
        if !due {
            return;
        }
        self.saved = at;
        self.changed = false;
        let quiet = || crate::repair_run::quiet_at(host, at);
        let result = self
            .save(at, store, quiet)
            .and_then(|()| self.keep(at, dir, host));
        self.rows.clear();
        match result {
            Ok(()) => self.said.clear(),
            Err(error) => self.say(&format!("node health is not stored: {error}")),
        }
    }

    fn restore(&mut self, states: Vec<(String, NodeState)>) {
        for (node, mut state) in states {
            state.stale = true;
            self.machines.entry(node).or_default().state = Some(state);
        }
    }

    fn judge(&mut self, at: i64, puller: &HealthPuller) {
        self.machines.retain(|id, _| puller.node(id).is_some());
        for (id, node) in puller.nodes() {
            let machine = self.machines.entry(id.to_owned()).or_default();
            if !machine.observe(node, at, FLOORS, self.release.as_deref()) {
                continue;
            }
            self.changed = true;
            if let Some(state) = &machine.state {
                let snapshot = node.snapshot.filter(|_| node.misses == 0);
                self.rows.push(Row::new(id, at, state.health, snapshot));
            }
        }
    }

    fn save(&self, at: i64, store: &mut Store, quiet: impl Fn() -> bool) -> io::Result<()> {
        let states = self
            .machines
            .iter()
            .filter_map(|(id, machine)| Some((id.as_str(), machine.state.as_ref()?)));
        store.save_health_states(at, states)?;
        // On Linux the repair worker tells them with its own, in one message.
        if !cfg!(target_os = "linux") {
            store.tell_repairs(at, "", quiet(), std::iter::empty())?;
        }
        Ok(())
    }

    fn keep(&mut self, at: i64, dir: &Path, host: &dyn Host) -> io::Result<()> {
        if self.history.is_none() {
            self.history = Some(History::open(dir)?);
        }
        let free = dir
            .to_str()
            .and_then(|dir| host.statvfs(dir).ok())
            .map(|fs| fs.avail);
        match &mut self.history {
            Some(history) => history.record(at, &self.rows, free),
            None => Ok(()),
        }
    }

    /// A lasting fault is said once.
    fn say(&mut self, fault: &str) {
        if self.said != fault {
            eprintln!("{fault}");
            self.said = fault.to_owned();
        }
    }
}

#[cfg(test)]
#[path = "tests/health_state_tests.rs"]
mod tests;
