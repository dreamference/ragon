//! What one fresh report of a node says about it (specs/DREAMFERENCE_NODE_HEALTH.md N8, N10): the
//! findings, worst first, and what could not be evaluated. Pure functions.

use crate::State;
use crate::health::{Measurement, Snapshot};
use serde::{Deserialize, Serialize};

/// The slowest decode speed of one stream that is still good, in tokens per second, per kind of
/// machine: half of what the release measured (`release/fit-table.json`). A kind the release has not
/// measured has no floor, and its speed is not evaluated. Never derived from a node's own past.
pub const FLOORS: &[(&str, f64)] = &[
    ("amd-ryzen-ai-max-395", 19.0),
    ("apple-m5-max", 40.3),
    ("apple-m5-pro", 22.8),
    ("nvidia-gb10", 34.1),
];
/// Between two reports, less decoding than this is idle time or a probe and says nothing on speed.
pub const MIN_TOKENS: f64 = 256.0;
pub const MIN_DECODE_SECS: f64 = 2.0;
/// Slow samples in a row that make a node degraded.
pub const SLOW_SAMPLES: u32 = 3;

/// The order is the order of badness.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    Healthy,
    Unknown,
    Degraded,
    Down,
}

/// What a finding is about. The order is the order of risk: of two equally bad findings the first
/// is the node's one reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    Reach,
    Model,
    Repair,
    Service,
    Memory,
    Disk,
    Hardware,
    Speed,
    Version,
}

impl Topic {
    pub fn as_str(self) -> &'static str {
        match self {
            Topic::Reach => "reach",
            Topic::Model => "model",
            Topic::Repair => "repair",
            Topic::Service => "service",
            Topic::Memory => "memory",
            Topic::Disk => "disk",
            Topic::Hardware => "hardware",
            Topic::Speed => "speed",
            Topic::Version => "version",
        }
    }

    pub fn next_step(self) -> &'static str {
        match self {
            Topic::Reach => {
                "Check that the node is on and on the network, and that Ragon runs there."
            }
            Topic::Model => "Open the node's status and look at its model server.",
            Topic::Repair => "Read the service's log on the node, mend it, then reset the repair.",
            Topic::Service => "Look at the service on the node. Ragon restarts the ones it may.",
            Topic::Memory => {
                "Close what uses memory on the node, or use fewer conversations at once."
            }
            Topic::Disk => "Free disk space on the node.",
            Topic::Hardware => "Open the node's status and read the detail.",
            Topic::Speed => "Look for other work on the node, or for heat.",
            Topic::Version => "Update Ragon on the node.",
        }
    }
}

/// The fields are in the order of the comparison.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub health: Health,
    pub topic: Topic,
    /// The item of the report, or the topic.
    pub component: String,
    pub reason: String,
}

impl Finding {
    pub fn new(health: Health, topic: Topic, component: &str, reason: impl Into<String>) -> Self {
        Self {
            health,
            topic,
            component: component.into(),
            reason: reason.into(),
        }
    }

    /// Worst first, then by risk, then by name, so that the same report always has the same reason.
    fn key(&self) -> (std::cmp::Reverse<Health>, Topic, &str) {
        (std::cmp::Reverse(self.health), self.topic, &self.component)
    }

    pub fn is_worse_than(&self, other: &Finding) -> bool {
        self.key() < other.key()
    }

    /// Whether the quiet hours do not hold it back: the primary gets no report from the node, its
    /// model server is dead, or a repair failed.
    pub fn urgent(&self) -> bool {
        let down = self.health == Health::Down;
        match self.topic {
            Topic::Reach => true,
            Topic::Model => down,
            Topic::Repair => down && self.reason.starts_with("repair failed"),
            _ => false,
        }
    }
}

/// The findings of a report, worst first, and what it does not let the primary judge.
#[derive(Debug, Default)]
pub struct Verdict {
    pub findings: Vec<Finding>,
    pub not_evaluated: Vec<String>,
}

/// The topic of an item, and whether its `down` means that something expected does not run. Pressure,
/// disks and hardware warnings make a node degraded, however bad they are.
fn topic(item: &str) -> Option<(Topic, bool)> {
    let name = item.split(':').next().unwrap_or(item);
    Some(match name {
        "engine_health" | "models" => (Topic::Model, true),
        "repair" => (Topic::Repair, true),
        "unit" => (Topic::Service, true),
        "psi" | "psi_trigger" | "mem_available" | "swap" | "oom_kills" => (Topic::Memory, false),
        "disk" => (Topic::Disk, false),
        // Many waiting requests are work, not ill health.
        "engine_counters" => return None,
        _ => (Topic::Hardware, false),
    })
}

pub fn verdict(snapshot: &Snapshot, slow: Option<Finding>, release: Option<&str>) -> Verdict {
    let mut verdict = Verdict::default();
    for item in &snapshot.items {
        let Some((topic, runs)) = topic(&item.name) else {
            continue;
        };
        let health = match item.state {
            State::Down if runs => Health::Down,
            State::Down | State::Degraded => Health::Degraded,
            State::Unknown => {
                verdict.not_evaluated.push(item.name.clone());
                continue;
            }
            State::Ok | State::Off => continue,
        };
        let finding = Finding::new(health, topic, &item.name, item.detail.as_str());
        verdict.findings.push(finding);
    }
    let answers = |state| state != State::Unknown;
    if !snapshot
        .items
        .iter()
        .any(|item| item.name == "engine_health" && answers(item.state))
    {
        let reason = "the report does not say whether the model server answers";
        let finding = Finding::new(Health::Unknown, Topic::Model, "engine_health", reason);
        verdict.findings.push(finding);
    }
    verdict.findings.extend(slow);
    match (&snapshot.product, release) {
        (Some(has), Some(release)) => match is_older(has, release) {
            Some(true) => verdict.findings.push(Finding::new(
                Health::Degraded,
                Topic::Version,
                "version",
                format!("Ragon {has} is older than this primary's {release}"),
            )),
            Some(false) => {}
            None => verdict.not_evaluated.push("version".into()),
        },
        _ => verdict.not_evaluated.push("version".into()),
    }
    // No release has a measured threshold for the sensors of any machine yet.
    verdict.not_evaluated.push("temperature".into());
    verdict.not_evaluated.sort();
    verdict.not_evaluated.dedup();
    verdict.findings.sort_by(|a, b| a.key().cmp(&b.key()));
    verdict
}

/// The engine's counters in one report. Both only grow while one engine runs.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Counters {
    tokens: f64,
    seconds: f64,
    running: f64,
}

impl Counters {
    fn of(snapshot: &Snapshot) -> Option<Self> {
        let read = |name: &str| match snapshot.measurement(&format!("engine_counters.{name}")) {
            Measurement::Value { value, .. } if value.is_finite() => Some(value),
            _ => None,
        };
        Some(Self {
            tokens: read("generation_tokens_total")?,
            seconds: read("decode_seconds_total")?,
            running: read("num_running_reqs")?,
        })
    }
}

/// The run of slow samples of one node.
#[derive(Debug, Default)]
pub struct Speed {
    last: Option<Counters>,
    run: u32,
    /// Stays until a sample is fast enough: an idle node has not become faster.
    slow: Option<Finding>,
    /// Whether the last report could be judged.
    pub evaluated: bool,
}

impl Speed {
    /// A round without a report breaks the run.
    pub fn missed(&mut self) {
        self.run = 0;
        self.last = None;
    }

    pub fn finding(&self) -> Option<Finding> {
        self.slow.clone()
    }

    pub fn observe(&mut self, snapshot: &Snapshot, floors: &[(&str, f64)]) {
        let floor = snapshot
            .hardware
            .as_deref()
            .and_then(|kind| floors.iter().find(|(name, _)| *name == kind));
        let (Some((_, floor)), Some(now)) = (floor, Counters::of(snapshot)) else {
            *self = Self::default();
            return;
        };
        self.evaluated = true;
        let Some(last) = self.last.replace(now) else {
            return;
        };
        let (tokens, seconds) = (now.tokens - last.tokens, now.seconds - last.seconds);
        if tokens < 0.0 || seconds < 0.0 {
            // Another engine: nothing of the old one counts.
            self.run = 0;
            self.slow = None;
            return;
        }
        // The floor is the speed of one stream.
        let one_stream = last.running <= 1.0 && now.running <= 1.0;
        if !one_stream || tokens < MIN_TOKENS || seconds < MIN_DECODE_SECS {
            return;
        }
        let speed = tokens / seconds;
        if speed >= *floor {
            self.run = 0;
            self.slow = None;
            return;
        }
        self.run += 1;
        if self.run >= SLOW_SAMPLES {
            let reason = format!(
                "writes {speed:.0} tokens per second; this kind of machine writes at least {floor:.0}"
            );
            self.slow = Some(Finding::new(
                Health::Degraded,
                Topic::Speed,
                "speed",
                reason,
            ));
        }
    }
}

/// Whether `has` is an older release than `wanted`, in the release's spelling (`0.9.12-rc.1`) or the
/// package's (`0.9.12rc1`). None when one of them is no release.
pub fn is_older(has: &str, wanted: &str) -> Option<bool> {
    Some(release(has)? < release(wanted)?)
}

/// The numbers without the zeros at the end, then the kind and number of a pre-release. A release
/// sorts after its own pre-releases.
fn release(text: &str) -> Option<(Vec<u64>, u8, u64)> {
    let text = text.trim().trim_start_matches('v');
    let text = text.split('+').next().unwrap_or(text);
    let end = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let (base, rest) = text.split_at(end);
    let mut numbers = base
        .trim_end_matches('.')
        .split('.')
        .map(|part| part.parse().ok())
        .collect::<Option<Vec<u64>>>()?;
    while numbers.last() == Some(&0) {
        numbers.pop();
    }
    if rest.is_empty() {
        return Some((numbers, u8::MAX, 0));
    }
    let rest = rest.trim_start_matches(['-', '.']);
    let word = rest.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    let number = rest[word.len()..].trim_start_matches('.');
    let kind = match word {
        "dev" => 0,
        "a" | "alpha" => 1,
        "b" | "beta" => 2,
        "rc" => 3,
        _ => return None,
    };
    Some((numbers, kind, number.parse().ok()?))
}
