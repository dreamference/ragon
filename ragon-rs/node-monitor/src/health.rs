//! The node's versioned health snapshot (specs/DREAMFERENCE_NODE_HEALTH.md §1 N1, N4).
//!
//! `status.json` is the `status --json` document with one more object, `health`. A reader that knows
//! only the older document keeps working, and a document without `health` still reads here as version
//! 0 with its measurements unsupported. The forced command `monitor-status` prints the file as it is.

use crate::fleet_config::node_health_enabled;
use crate::host::Host;
use crate::health_identity::{self, Identity};
use crate::{Item, State, status_json};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// The version this build writes. A later version may add fields; it may not change these.
pub const VERSION: u32 = 1;
pub const STATUS_FILE: &str = "status.json";
/// The most a snapshot may hold, written or read.
pub const MAX_SNAPSHOT_BYTES: usize = 128 * 1024;
/// An item the sampler no longer reports is dropped after two of its slowest interval (disks, 5 min).
const ITEM_KEEP_SECS: i64 = 600;
const MAX_RUN_CHARS: usize = 64;
const MAX_IDENTITY_CHARS: usize = 64;
/// An update replaces the package under a running monitor.
const IDENTITY_SECS: i64 = 300;

/// The measurements this version can report: the item, the key in its values, and the unit.
pub(crate) const MEASUREMENTS: &[(&str, &str, &str)] = &[
    ("engine_counters", "decode_seconds_total", "s"),
    ("engine_counters", "generation_tokens_total", "{token}"),
    ("engine_counters", "num_queue_reqs", "{request}"),
    ("engine_counters", "num_running_reqs", "{request}"),
    (
        "engine_counters",
        "time_to_first_token_seconds_count",
        "{request}",
    ),
    ("engine_counters", "time_to_first_token_seconds_sum", "s"),
    ("engine_health", "ms", "ms"),
    ("mem_available", "bytes", "By"),
    ("oom_kills", "total", "{kill}"),
    ("psi", "full_avg60", "%"),
    ("psi", "some_avg60", "%"),
    ("swap", "used_bytes", "By"),
];

/// Builds the document from the latest reading of every item and the time it was taken.
fn document(
    run: &str,
    sequence: u64,
    now: i64,
    latest: &BTreeMap<String, (i64, Item)>,
    identity: &Identity,
) -> Value {
    let items: Vec<Item> = latest.values().map(|(_, item)| item.clone()).collect();
    let mut doc = status_json(&items);
    let mut measurements = Map::new();
    for (item, key, unit) in MEASUREMENTS {
        let read = latest
            .get(*item)
            .and_then(|(ts, item)| Some((ts, item.values.get(*key)?.as_f64()?)));
        // An absent sensor is null, never zero.
        measurements.insert(
            format!("{item}.{key}"),
            json!({
                "unit": unit,
                "value": read.map(|(_, value)| value),
                "age_s": read.map(|(ts, _)| (now - ts).max(0)),
            }),
        );
    }
    doc["health"] = json!({
        "version": VERSION,
        "run": run,
        "sequence": sequence,
        "capabilities": measurements.keys().collect::<Vec<_>>(),
        "measurements": measurements,
    });
    // Left out when unknown, as an older version does.
    for (key, value) in [
        ("product", identity.product.as_deref()),
        ("hardware", identity.hardware),
    ] {
        if let Some(value) = value {
            doc["health"][key] = json!(value);
        }
    }
    doc
}

/// `[features] node_health` of this node, read each time so that it applies without a restart.
pub fn enabled_on(host: &dyn Host) -> bool {
    host.home().is_some_and(|home| {
        match host.read_file(&format!("{home}/.config/dreamference/config.toml")) {
            Ok(config) => node_health_enabled(&config),
            // An install that never wrote a setting has the default.
            Err(error) => error.kind() == io::ErrorKind::NotFound,
        }
    })
}

/// Writes the snapshot of this node while `[features] node_health` is on.
pub struct Reporter {
    path: PathBuf,
    run: String,
    sequence: u64,
    latest: BTreeMap<String, (i64, Item)>,
    retired: bool,
    identity: Identity,
    identified: Option<i64>,
}

impl Reporter {
    /// `dir` is the monitor's state directory; `run` names this process, so a restarted reporter's
    /// sequence is not taken for an old one.
    pub fn new(dir: &Path, run: String) -> Self {
        Self {
            path: dir.join(STATUS_FILE),
            run,
            sequence: 0,
            latest: BTreeMap::new(),
            retired: false,
            identity: Identity::default(),
            identified: None,
        }
    }

    /// Reads what this node is: the machine once, the installed version every few minutes.
    pub fn identify(&mut self, now: i64, host: &dyn Host) {
        match self.identified {
            None => self.identity = Identity::read(host),
            Some(last) if (0..IDENTITY_SECS).contains(&(now - last)) => return,
            Some(_) => self.identity.product = health_identity::product(host),
        }
        self.identified = Some(now);
    }

    /// Takes the items of one sampler tick. Switched off, it removes the snapshot an earlier run
    /// left, so that the primary reads "no report" and not an old one.
    pub fn observe(&mut self, now: i64, items: &[Item], enabled: bool) -> io::Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        for item in items {
            self.latest.insert(item.name.clone(), (now, item.clone()));
        }
        self.latest.retain(|_, (ts, _)| now - *ts <= ITEM_KEEP_SECS);
        if !enabled {
            if !self.retired {
                self.retire()?;
                self.retired = true;
            }
            return Ok(());
        }
        self.retired = false;
        self.sequence += 1;
        let text =
            document(&self.run, self.sequence, now, &self.latest, &self.identity).to_string();
        if text.len() > MAX_SNAPSHOT_BYTES {
            return Err(io::Error::other("the health snapshot exceeds its size cap"));
        }
        self.write(&text)
    }

    /// Removes only a snapshot this module wrote.
    fn retire(&self) -> io::Result<()> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        match Snapshot::parse(&text) {
            Ok(snapshot) if snapshot.version > 0 => std::fs::remove_file(&self.path),
            _ => Ok(()),
        }
    }

    /// Owner-only and renamed into place: a reader never sees half a snapshot.
    fn write(&self, text: &str) -> io::Result<()> {
        let partial = self.path.with_extension("json.partial");
        match std::fs::remove_file(&partial) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(&partial)?.write_all(text.as_bytes())?;
        std::fs::rename(&partial, &self.path)
    }
}

/// One item of a peer's snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemReading {
    pub name: String,
    pub state: State,
    pub detail: String,
}

/// What a snapshot says about one measurement.
#[derive(Clone, Debug, PartialEq)]
pub enum Measurement {
    /// `age_secs` is the reading's age when the peer wrote the snapshot, on the peer's own clock.
    Value {
        value: f64,
        unit: String,
        age_secs: u64,
    },
    /// The peer knows the measurement and has no reading of it.
    Unavailable,
    /// The peer's version does not report it.
    Unsupported,
}

/// A peer's snapshot as the primary reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    /// 0 for a document from before the versioned snapshot.
    pub version: u32,
    /// The reporter's process and its count of snapshots; none before version 1.
    pub position: Option<(String, u64)>,
    pub node: State,
    pub items: Vec<ItemReading>,
    /// The peer's installed Ragon and its kind of machine, when it says so.
    pub product: Option<String>,
    pub hardware: Option<String>,
    capabilities: Vec<String>,
    measurements: BTreeMap<String, WireMeasurement>,
}

#[derive(Deserialize)]
struct WireDocument {
    node: WireNode,
    #[serde(default)]
    items: Vec<WireItem>,
    health: Option<WireHealth>,
}

#[derive(Deserialize)]
struct WireNode {
    state: String,
}

#[derive(Deserialize)]
struct WireItem {
    name: String,
    state: String,
    #[serde(default)]
    detail: String,
}

#[derive(Deserialize)]
struct WireHealth {
    version: u32,
    run: String,
    sequence: u64,
    #[serde(default)]
    capabilities: Vec<String>,
    #[serde(default)]
    measurements: BTreeMap<String, WireMeasurement>,
    product: Option<String>,
    hardware: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct WireMeasurement {
    #[serde(default)]
    unit: String,
    value: Option<f64>,
    age_s: Option<u64>,
}

/// A state word of a later version reads as unknown.
fn state(word: &str) -> State {
    [State::Ok, State::Degraded, State::Down, State::Off]
        .into_iter()
        .find(|state| state.as_str() == word)
        .unwrap_or(State::Unknown)
}

impl Snapshot {
    /// Reads a whole document of any version, or refuses it; nothing of a cut one is used.
    pub fn parse(text: &str) -> io::Result<Self> {
        if text.len() > MAX_SNAPSHOT_BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let doc: WireDocument = serde_json::from_str(text)?;
        let short =
            |text: Option<String>| text.filter(|text| text.chars().count() <= MAX_IDENTITY_CHARS);
        let (version, position, capabilities, measurements, identity) = match doc.health {
            None => (0, None, Vec::new(), BTreeMap::new(), (None, None)),
            Some(h) if h.version == 0 || h.run.chars().count() > MAX_RUN_CHARS => {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Some(h) => (
                h.version,
                Some((h.run, h.sequence)),
                h.capabilities,
                h.measurements,
                (short(h.product), short(h.hardware)),
            ),
        };
        Ok(Self {
            version,
            position,
            node: state(&doc.node.state),
            items: doc
                .items
                .into_iter()
                .map(|i| ItemReading {
                    state: state(&i.state),
                    name: i.name,
                    detail: i.detail,
                })
                .collect(),
            product: identity.0,
            hardware: identity.1,
            capabilities,
            measurements,
        })
    }

    /// Whether this is a later sample than the one at `seen`. A document without a position cannot
    /// say, and counts as new.
    pub fn is_newer_than(&self, seen: Option<&(String, u64)>) -> bool {
        match (&self.position, seen) {
            (Some((run, sequence)), Some((seen_run, seen_sequence))) => {
                run != seen_run || sequence > seen_sequence
            }
            _ => true,
        }
    }

    pub fn measurement(&self, name: &str) -> Measurement {
        match self.measurements.get(name) {
            Some(WireMeasurement {
                unit,
                value: Some(value),
                age_s: Some(age),
            }) => Measurement::Value {
                value: *value,
                unit: unit.clone(),
                age_secs: *age,
            },
            Some(_) => Measurement::Unavailable,
            None if self.capabilities.iter().any(|c| c == name) => Measurement::Unavailable,
            None => Measurement::Unsupported,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Weight;

    fn memory(bytes: u64) -> Item {
        Item::new("mem_available", State::Ok, Weight::Node, "free")
            .with_values(json!({ "bytes": bytes }))
    }

    fn read(dir: &Path) -> Snapshot {
        Snapshot::parse(&std::fs::read_to_string(dir.join(STATUS_FILE)).unwrap()).unwrap()
    }

    #[test]
    fn a_snapshot_carries_version_sequence_ages_and_absent_sensors() {
        let dir = tempfile::tempdir().unwrap();
        let mut reporter = Reporter::new(dir.path(), "run-1".into());
        reporter.observe(100, &[memory(7)], true).unwrap();
        let health = Item::new("engine_health", State::Down, Weight::Node, "refused");
        reporter.observe(115, &[health], true).unwrap();
        let snapshot = read(dir.path());
        assert_eq!(snapshot.version, VERSION);
        assert_eq!(snapshot.position, Some(("run-1".into(), 2)));
        assert_eq!(snapshot.node, State::Down);
        assert_eq!(snapshot.items.len(), 2);
        assert_eq!(
            snapshot.measurement("mem_available.bytes"),
            Measurement::Value {
                value: 7.0,
                unit: "By".into(),
                age_secs: 15
            }
        );
        assert_eq!(
            snapshot.measurement("engine_health.ms"),
            Measurement::Unavailable
        );
        assert_eq!(snapshot.measurement("gpu.watts"), Measurement::Unsupported);
        reporter
            .observe(100 + ITEM_KEEP_SECS + 1, &[], true)
            .unwrap();
        assert_eq!(
            read(dir.path()).items.len(),
            2,
            "an idle tick writes nothing"
        );
        reporter
            .observe(
                101 + ITEM_KEEP_SECS,
                &[Item::new("swap", State::Ok, Weight::Item, "")],
                true,
            )
            .unwrap();
        assert!(
            read(dir.path())
                .items
                .iter()
                .all(|i| i.name != "mem_available")
        );
    }

    /// `tests/test_node_monitor_status.py` sends the same file through the forced command.
    #[test]
    fn the_shared_fixture_is_what_version_1_writes() {
        let latest = [
            memory(8_589_934_592),
            Item::new("engine_health", State::Ok, Weight::Node, "answered in 3 ms")
                .with_values(json!({ "ms": 3 })),
        ]
        .map(|item| (item.name.clone(), (90, item)));
        let fixture = include_str!("../tests/fixtures/health-v1.json");
        assert_eq!(
            serde_json::from_str::<Value>(fixture).unwrap(),
            document(
                "1700000000-42",
                7,
                100,
                &BTreeMap::from(latest),
                &Identity::default()
            )
        );
        assert_eq!(Snapshot::parse(fixture).unwrap().version, 1);
    }

    #[test]
    fn switched_off_writes_nothing_and_removes_only_its_own_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATUS_FILE);
        let mut reporter = Reporter::new(dir.path(), "run-1".into());
        reporter.observe(1, &[memory(7)], false).unwrap();
        assert!(!path.exists());
        reporter.observe(2, &[memory(7)], true).unwrap();
        assert!(path.exists());
        reporter.observe(3, &[memory(7)], false).unwrap();
        assert!(!path.exists());
        std::fs::write(&path, r#"{"node":{"state":"ok"},"items":[]}"#).unwrap();
        Reporter::new(dir.path(), "run-2".into())
            .observe(4, &[memory(7)], false)
            .unwrap();
        assert!(path.exists(), "a document of another writer stays");
    }

    #[test]
    fn a_snapshot_says_what_the_node_is_and_follows_an_update() {
        use crate::fake::FakeHost;
        let host = |version: &str| {
            let lib = "/home/u/.local/share/dreamference/venv/lib";
            let package = format!("dreamference-{version}.dist-info");
            let mut host = FakeHost::default()
                .dir(lib, &["python3.12"])
                .dir(&format!("{lib}/python3.12/site-packages"), &[&package])
                .file("/proc/cpuinfo", "model name\t: AMD RYZEN AI MAX+ 395\n");
            host.home = Some("/home/u".into());
            host
        };
        let dir = tempfile::tempdir().unwrap();
        let mut reporter = Reporter::new(dir.path(), "r".into());
        let mut says = |now, version| {
            reporter.identify(now, &host(version));
            reporter.observe(now, &[memory(7)], true).unwrap();
            let snapshot = read(dir.path());
            (snapshot.product.unwrap(), snapshot.hardware.unwrap())
        };
        let chip = "amd-ryzen-ai-max-395".to_owned();
        assert_eq!(says(1000, "0.9.11"), ("0.9.11".into(), chip.clone()));
        assert_eq!(says(1000 + IDENTITY_SECS - 1, "0.9.12").0, "0.9.11");
        assert_eq!(
            says(1000 + IDENTITY_SECS, "0.9.12"),
            ("0.9.12".into(), chip)
        );

        let long = format!(
            r#"{{"node":{{"state":"ok"}},"health":{{"version":1,"run":"r","sequence":1,"product":"{}"}}}}"#,
            "9".repeat(MAX_IDENTITY_CHARS + 1)
        );
        assert_eq!(Snapshot::parse(&long).unwrap().product, None);
    }

    #[cfg(unix)]
    #[test]
    fn the_snapshot_is_owner_only_and_does_not_follow_a_planted_link() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "keep").unwrap();
        std::os::unix::fs::symlink(&victim, dir.path().join("status.json.partial")).unwrap();
        Reporter::new(dir.path(), "r".into())
            .observe(1, &[memory(7)], true)
            .unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
        let mode = std::fs::metadata(dir.path().join(STATUS_FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn older_and_newer_documents_are_read_and_broken_ones_refused() {
        let old =
            Snapshot::parse(r#"{"node":{"state":"degraded"},"items":[{"name":"a","state":"ok"}]}"#)
                .unwrap();
        assert_eq!((old.version, old.node), (0, State::Degraded));
        assert_eq!(
            old.measurement("mem_available.bytes"),
            Measurement::Unsupported
        );
        let new = Snapshot::parse(
            r#"{"node":{"state":"melting","why":1},"items":[],"later":[],
                "health":{"version":9,"run":"r","sequence":4,"capabilities":["a.b"],"extra":{}}}"#,
        )
        .unwrap();
        assert_eq!((new.version, new.node), (9, State::Unknown));
        assert_eq!(new.measurement("a.b"), Measurement::Unavailable);
        for bad in [
            "",
            "[]",
            r#"{"node":{"state":"ok"},"items":["#,
            r#"{"node":{"state":"ok"},"health":{"version":1}}"#,
            r#"{"node":{"state":"ok"},"health":{"version":0,"run":"r","sequence":1}}"#,
        ] {
            assert!(Snapshot::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_restarted_reporter_is_newer_and_a_repeated_sequence_is_not() {
        let at = |run: &str, sequence| Snapshot {
            product: None,
            hardware: None,
            version: 1,
            position: Some((run.into(), sequence)),
            node: State::Ok,
            items: vec![],
            capabilities: vec![],
            measurements: BTreeMap::new(),
        };
        let seen = Some(("a".to_string(), 5));
        assert!(!at("a", 5).is_newer_than(seen.as_ref()));
        assert!(!at("a", 4).is_newer_than(seen.as_ref()));
        assert!(at("a", 6).is_newer_than(seen.as_ref()));
        assert!(at("b", 1).is_newer_than(seen.as_ref()));
    }
}
