use super::*;
use crate::fleet_alerts::{Event, Kind};
use crate::health::Snapshot;
use crate::health_rules::{SLOW_SAMPLES, is_older};
use serde_json::{Value, json};

const T0: i64 = 1_800_000_000;
const ROUND: i64 = 20;

/// The reports of one node and the machine that judges them.
struct Node {
    machine: Machine,
    at: i64,
    received: Option<Duration>,
    misses: u32,
    snapshot: Option<Snapshot>,
    release: Option<&'static str>,
    items: Vec<(&'static str, &'static str, &'static str)>,
    hardware: Option<&'static str>,
    product: Option<&'static str>,
    counters: Option<(f64, f64, f64)>,
    repairs: Vec<crate::Item>,
}

impl Node {
    fn new() -> Self {
        Self {
            machine: Machine::default(),
            at: T0,
            received: None,
            misses: 0,
            snapshot: None,
            release: Some("0.9.12"),
            items: vec![("engine_health", "ok", "answered in 3 ms")],
            hardware: Some("nvidia-gb10"),
            product: Some("0.9.12"),
            counters: Some((0.0, 0.0, 0.0)),
            repairs: Vec::new(),
        }
    }

    /// A node that has reported twice.
    fn healthy() -> Self {
        let mut node = Self::new();
        node.report();
        node.report();
        assert_eq!(node.state().health, Health::Healthy);
        node
    }

    fn text(&self) -> String {
        let measurement = |value: Option<f64>| json!({"unit": "", "value": value, "age_s": 0});
        let counters = self.counters;
        let mut health = json!({"version": 1, "run": "r", "sequence": self.at, "measurements": {
            "engine_counters.generation_tokens_total": measurement(counters.map(|c| c.0)),
            "engine_counters.decode_seconds_total": measurement(counters.map(|c| c.1)),
            "engine_counters.num_running_reqs": measurement(counters.map(|c| c.2)),
        }});
        if let Some(hardware) = self.hardware {
            health["hardware"] = json!(hardware);
        }
        if let Some(product) = self.product {
            health["product"] = json!(product);
        }
        let item = |name: &str, state: &str, detail: &str| json!({"name": name, "state": state, "detail": detail});
        let items = self
            .items
            .iter()
            .map(|(name, state, detail)| item(name, state, detail));
        let repairs = self.repairs.iter();
        let repairs = repairs.map(|i| item(&i.name, i.state.as_str(), &i.detail));
        let items: Vec<Value> = items.chain(repairs).collect();
        json!({"node": {"state": "ok"}, "items": items, "health": health}).to_string()
    }

    fn round(&mut self, miss: Option<Miss>) {
        self.at += ROUND;
        match miss {
            Some(_) => self.misses += 1,
            None => {
                self.misses = 0;
                self.received = Some(Duration::from_secs((self.at - T0) as u64));
                self.snapshot = Some(Snapshot::parse(&self.text()).unwrap());
            }
        }
        let health = NodeHealth {
            snapshot: self.snapshot.as_ref(),
            received: self.received,
            miss,
            misses: self.misses,
        };
        assert!(self.machine.observe(health, self.at, FLOORS, self.release));
        assert!(!self.machine.observe(health, self.at, FLOORS, self.release));
    }

    fn report(&mut self) {
        self.round(None);
    }

    fn miss(&mut self, miss: Miss) {
        self.round(Some(miss));
    }

    /// One sample of `tokens` in `seconds`, with `running` requests at its end.
    fn decode(&mut self, tokens: f64, seconds: f64, running: f64) {
        let (all, time, _) = self.counters.unwrap_or_default();
        self.counters = Some((all + tokens, time + seconds, running));
        self.report();
    }

    fn state(&self) -> &NodeState {
        self.machine.state.as_ref().unwrap()
    }

    fn health(&self) -> Health {
        self.state().health
    }
}

#[test]
fn three_samples_below_the_floor_of_every_machine_degrade_it_and_a_good_one_ends_it() {
    for (hardware, floor) in FLOORS {
        let mut node = Node::healthy();
        node.hardware = Some(hardware);
        node.report();
        for _ in 0..5 {
            node.decode((floor + 0.1) * 20.0, 20.0, 1.0);
            assert_eq!(node.health(), Health::Healthy, "{hardware} above its floor");
        }
        for sample in 1..=SLOW_SAMPLES {
            assert_eq!(node.health(), Health::Healthy, "{hardware}, {sample}");
            node.decode((floor - 0.1) * 20.0, 20.0, 1.0);
        }
        assert_eq!(node.health(), Health::Degraded, "{hardware}");
        assert!(node.state().reason.contains("tokens per second"));
        // It has not become faster by doing nothing.
        node.report();
        node.report();
        assert_eq!(node.health(), Health::Degraded);
        node.decode((floor + 0.1) * 20.0, 20.0, 0.0);
        node.report();
        assert_eq!(node.health(), Health::Healthy);
    }
}

#[test]
fn idle_tiny_and_shared_samples_do_not_count_and_a_miss_or_a_new_engine_breaks_the_run() {
    let slow = |node: &mut Node| node.decode(300.0, 30.0, 1.0);
    let mut node = Node::healthy();
    for _ in 0..6 {
        node.decode(0.0, 0.0, 0.0);
        // A liveness probe.
        node.decode(1.0, 1.0, 1.0);
        node.decode(255.0, 100.0, 1.0);
        // Several requests share the machine; the sample after it began with them.
        node.decode(300.0, 30.0, 4.0);
        slow(&mut node);
    }
    assert_eq!(node.health(), Health::Healthy);

    // Idle rounds between slow ones do not break the run.
    let mut node = Node::healthy();
    for _ in 0..3 {
        slow(&mut node);
        node.report();
    }
    assert_eq!(node.health(), Health::Degraded);

    let mut node = Node::healthy();
    slow(&mut node);
    slow(&mut node);
    node.miss(Miss::Connection);
    slow(&mut node);
    slow(&mut node);
    slow(&mut node);
    assert_eq!(
        node.health(),
        Health::Healthy,
        "the first after a miss has no start"
    );
    node.counters = Some((10.0, 1.0, 1.0));
    node.report();
    slow(&mut node);
    slow(&mut node);
    assert_eq!(
        node.health(),
        Health::Healthy,
        "a restarted engine starts anew"
    );
    slow(&mut node);
    assert_eq!(node.health(), Health::Degraded);
}

#[test]
fn without_a_measured_machine_or_counters_the_speed_is_not_evaluated() {
    let missing = |node: &Node| node.state().not_evaluated.contains(&"speed".to_owned());
    for (hardware, counters) in [
        (None, Some((0.0, 0.0, 0.0))),
        (Some("a-later-machine"), Some((0.0, 0.0, 0.0))),
        (Some("nvidia-gb10"), None),
    ] {
        let mut node = Node::healthy();
        assert!(!missing(&node));
        (node.hardware, node.counters) = (hardware, counters);
        for _ in 0..5 {
            if counters.is_some() {
                node.decode(300.0, 300.0, 1.0);
            } else {
                node.report();
            }
            assert_eq!(node.health(), Health::Healthy);
            assert!(missing(&node));
        }
    }
}

#[test]
fn what_an_engine_writes_today_has_no_decode_time_and_reads_as_not_evaluated() {
    let dir = tempfile::tempdir().unwrap();
    let mut reporter = crate::health::Reporter::new(dir.path(), "r".into());
    let counters = crate::Item::new("engine_counters", crate::State::Ok, crate::Weight::Item, "")
        .with_values(json!({"generation_tokens_total": 5, "num_running_reqs": 1}));
    reporter.observe(1, &[counters], true).unwrap();
    let text = std::fs::read_to_string(dir.path().join(crate::health::STATUS_FILE)).unwrap();
    let mut speed = Speed::default();
    let mut snapshot = Snapshot::parse(&text).unwrap();
    snapshot.hardware = Some("nvidia-gb10".into());
    speed.observe(&snapshot, FLOORS);
    assert!(!speed.evaluated);
}

#[test]
fn every_kind_of_finding_gives_its_state_and_a_reading_that_is_absent_gives_none() {
    let engine = ("engine_health", "ok", "answered");
    for (item, state, health) in [
        ("engine_health", "down", Health::Down),
        ("models", "down", Health::Down),
        ("unit:ragon-web.service", "down", Health::Down),
        ("repair:web", "down", Health::Down),
        ("psi", "degraded", Health::Degraded),
        ("mem_available", "down", Health::Degraded),
        ("swap", "degraded", Health::Degraded),
        ("oom_kills", "degraded", Health::Degraded),
        ("disk:/", "degraded", Health::Degraded),
        ("disk:/", "down", Health::Degraded),
        ("gpu", "degraded", Health::Degraded),
        ("engine_counters", "degraded", Health::Healthy),
        ("psi", "off", Health::Healthy),
        ("disk:/", "unknown", Health::Healthy),
        ("a_later_item", "a_later_state", Health::Healthy),
    ] {
        let mut node = Node::healthy();
        node.items = vec![engine, (item, state, "the detail")];
        if item == engine.0 {
            node.items.remove(0);
        }
        node.report();
        assert_eq!(node.health(), health, "{item} {state}");
        if health != Health::Healthy {
            assert_eq!(node.state().reason, "the detail");
            assert!(!node.state().next_step.is_empty());
        }
        let absent = state == "unknown" || state == "a_later_state";
        let listed = node.state().not_evaluated.iter().any(|name| name == item);
        assert_eq!(listed, absent, "{item} {state}");
    }
    for items in [vec![], vec![("engine_health", "unknown", "")]] {
        let mut node = Node::healthy();
        node.items = items;
        node.report();
        assert_eq!(node.health(), Health::Unknown);
        assert_eq!(node.state().incident, None, "nobody is woken for it");
    }
}

#[test]
fn a_repair_that_fails_on_a_node_is_urgent_and_told_in_the_ledgers_own_words() {
    use crate::repair::{Caller, Ledger, Request, ServiceKey, ServiceManager, Target, UnitState};
    struct Dead;
    impl ServiceManager for Dead {
        fn states(&self) -> Vec<(Target, UnitState)> {
            let web = ServiceKey::Web;
            vec![(Target::Service(web), self.state(web))]
        }
        fn state(&self, _: ServiceKey) -> UnitState {
            UnitState::Failed { unrepairable: None }
        }
        fn restart(&self, _: ServiceKey) -> io::Result<()> {
            Ok(())
        }
        fn stop(&self, _: ServiceKey) -> io::Result<()> {
            Ok(())
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::new(dir.path());
    let mut primary = Primary::new();
    let mut node = Node::healthy();
    let mut told = Vec::new();
    for _ in 0..30 {
        let record = ledger.observe(node.at, &Dead).unwrap();
        let request = Request {
            caller: Caller::NodeMonitor,
            service: ServiceKey::Web,
            generation: record.open(ServiceKey::Web).map(|open| open.generation),
            id: node.at.to_string(),
        };
        let at = node.at;
        ledger.request(&request, &|| true, &|| at, &Dead).unwrap();
        // What the reporter puts into the node's snapshot.
        node.repairs = ledger.items(node.at);
        node.report();
        assert_eq!(node.health(), Health::Down);
        told.extend(primary.tell(true, &[("a", &node)]));
    }
    let reasons: Vec<&str> = told.iter().map(|t| t[0].reason.as_str()).collect();
    assert_eq!(reasons, ["repair failed after 3 tries"]);
}

#[test]
fn the_one_reason_is_the_worst_then_the_riskiest_then_the_first_by_name() {
    let mut node = Node::healthy();
    node.items = vec![
        ("disk:/z", "down", "z is full"),
        ("disk:/a", "degraded", "a is filling"),
        ("psi", "degraded", "pressure"),
        ("unit:b", "down", "b is dead"),
        ("engine_health", "down", "refused"),
    ];
    let mut reasons = Vec::new();
    while !node.items.is_empty() {
        node.report();
        reasons.push(node.state().reason.clone());
        let reason = reasons.last().unwrap().clone();
        node.items.retain(|(_, _, detail)| *detail != reason);
        if !node
            .items
            .iter()
            .any(|(name, _, _)| *name == "engine_health")
        {
            node.items.push(("engine_health", "ok", ""));
        }
        if node.items.len() == 1 {
            break;
        }
        node.items.rotate_left(1);
    }
    assert_eq!(
        reasons,
        [
            "refused",
            "b is dead",
            "pressure",
            "a is filling",
            "z is full"
        ]
    );
}

#[test]
fn an_older_ragon_than_the_primarys_degrades_and_an_unreadable_one_is_not_evaluated() {
    for (has, wanted, older) in [
        ("0.9.11", "0.9.12", Some(true)),
        ("0.9.9", "0.9.12", Some(true)),
        ("0.9.12rc1", "0.9.12", Some(true)),
        ("0.9.12rc2", "0.9.12-rc.10", Some(true)),
        ("0.9.12-rc.1", "0.9.12rc1", Some(false)),
        ("0.9.12", "0.9.12rc1", Some(false)),
        ("0.9.12", "0.9.12", Some(false)),
        ("v1.0", "1.0.0", Some(false)),
        ("0.9.12+local", "0.9.12", Some(false)),
        ("1.0.0", "0.9.12", Some(false)),
        ("main", "0.9.12", None),
        ("", "0.9.12", None),
        ("0.9.12-next.1", "0.9.12", None),
    ] {
        assert_eq!(is_older(has, wanted), older, "{has} {wanted}");
    }
    let mut node = Node::healthy();
    node.product = Some("0.9.11");
    node.report();
    assert_eq!(node.health(), Health::Degraded);
    assert_eq!(
        node.state().reason,
        "Ragon 0.9.11 is older than this primary's 0.9.12"
    );
    for (product, release) in [(None, Some("0.9.12")), (Some("0.9.11"), None)] {
        let mut node = Node::healthy();
        (node.product, node.release) = (product, release);
        node.report();
        assert_eq!(node.health(), Health::Healthy);
        assert!(node.state().not_evaluated.contains(&"version".to_owned()));
    }
}

#[test]
fn one_miss_makes_the_reading_old_two_make_the_state_unknown_and_two_reports_mend_it() {
    let mut node = Node::healthy();
    node.miss(Miss::Connection);
    assert_eq!((node.health(), node.state().stale), (Health::Healthy, true));
    node.miss(Miss::NotAdvanced);
    assert_eq!((node.health(), node.state().stale), (Health::Unknown, true));
    assert!(node.state().reason.contains("stands still"));
    node.report();
    assert_eq!(
        (node.health(), node.state().stale),
        (Health::Unknown, false)
    );
    node.miss(Miss::Connection);
    node.report();
    assert_eq!(
        node.health(),
        Health::Unknown,
        "the two must follow each other"
    );
    node.report();
    assert_eq!(node.health(), Health::Healthy);
    assert_eq!(node.state().since, node.at);
    assert!(node.state().reason.is_empty());

    // The first report ever is one round as well.
    let mut node = Node::new();
    node.report();
    assert_eq!(node.health(), Health::Unknown);
    assert_eq!(node.state().incident, None);
    node.report();
    assert_eq!(node.health(), Health::Healthy);
}

#[test]
fn an_incident_ends_after_ten_healthy_minutes_and_a_relapse_belongs_to_it() {
    let mut node = Node::healthy();
    let ill = ("disk:/", "degraded", "filling");
    node.items.push(ill);
    node.report();
    let opened = node.at;
    node.items.pop();
    for _ in 0..20 {
        node.report();
    }
    node.items.push(ill);
    node.report();
    node.items.pop();
    node.report();
    node.report();
    let healthy = node.at;
    while node.at < healthy + RECOVERY_SECS - ROUND {
        node.report();
        assert_eq!(node.state().incident.as_ref().unwrap().ended, None);
    }
    node.report();
    let incident = node.state().incident.clone().unwrap();
    assert_eq!((incident.opened, incident.ended), (opened, Some(healthy)));
    // Then a new one.
    node.items.push(ill);
    node.report();
    let incident = node.state().incident.clone().unwrap();
    assert_eq!((incident.opened, incident.ended), (node.at, None));
}

#[test]
fn a_node_that_does_not_report_is_unknown_and_no_incident() {
    for (miss, ill) in [
        (Miss::NoReport, false),
        (Miss::Unsupported, false),
        (Miss::NoRoute, true),
        (Miss::Connection, true),
        (Miss::TimedOut, true),
        (Miss::Interrupted, true),
        (Miss::Invalid, true),
        (Miss::NotAdvanced, true),
    ] {
        let mut node = Node::new();
        node.miss(miss);
        node.miss(miss);
        assert_eq!(node.health(), Health::Unknown);
        assert_eq!(node.state().incident.is_some(), ill, "{miss:?}");
    }
}

/// Stores what the nodes' machines say and tells it, as the primary does.
struct Primary {
    store: Store,
    db: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

impl Primary {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("monitor.sqlite");
        Self {
            store: Store::open(&db).unwrap(),
            db,
            _dir: dir,
        }
    }

    fn tell(&mut self, quiet: bool, nodes: &[(&str, &Node)]) -> Vec<Vec<Event>> {
        // Each tick comes from a primary that has just restarted.
        self.store = Store::open(&self.db).unwrap();
        let at = nodes[0].1.at;
        let states = nodes.iter().map(|(name, node)| (*name, node.state()));
        self.store.save_health_states(at, states).unwrap();
        let before = Store::read_notices(&self.db, 0).unwrap().notices.len();
        for _ in 0..3 {
            let none = std::iter::empty();
            self.store.tell_repairs(at, "primary", quiet, none).unwrap();
        }
        let notices = Store::read_notices(&self.db, 0).unwrap().notices;
        notices.into_iter().skip(before).map(|n| n.events).collect()
    }
}

#[test]
fn an_incident_is_told_once_at_its_start_when_it_gets_urgent_and_at_its_end() {
    let mut primary = Primary::new();
    let mut node = Node::healthy();
    assert!(primary.tell(false, &[("a", &node)]).is_empty());
    node.items.push(("disk:/", "degraded", "filling"));
    node.report();
    let told = primary.tell(false, &[("a", &node)]);
    assert_eq!(told.len(), 1);
    assert_eq!(
        (told[0][0].kind, told[0][0].component.as_str()),
        (Kind::Red, "disk")
    );
    node.report();
    assert!(primary.tell(false, &[("a", &node)]).is_empty());
    node.items[0] = ("engine_health", "down", "refused");
    node.report();
    let told = primary.tell(false, &[("a", &node)]);
    assert_eq!((told.len(), told[0][0].reason.as_str()), (1, "refused"));
    node.items = vec![("engine_health", "ok", "")];
    let mut ends = 0;
    for _ in 0..40 {
        node.report();
        for events in primary.tell(false, &[("a", &node)]) {
            assert_eq!((events.len(), events[0].kind), (1, Kind::Green));
            ends += 1;
        }
    }
    assert_eq!(ends, 1);
}

#[test]
fn a_node_that_is_lost_in_the_quiet_hours_is_told_at_once_and_its_return_afterwards() {
    let mut primary = Primary::new();
    let mut node = Node::healthy();
    node.items.push(("disk:/", "degraded", "filling"));
    node.report();
    assert!(primary.tell(true, &[("a", &node)]).is_empty());
    node.miss(Miss::Connection);
    assert!(primary.tell(true, &[("a", &node)]).is_empty(), "one miss");
    node.miss(Miss::Connection);
    let told = primary.tell(true, &[("a", &node)]);
    assert_eq!(told.len(), 1);
    assert_eq!(
        (told[0][0].component.as_str(), told[0][0].reason.as_str()),
        ("reach", "the node does not answer")
    );
    node.miss(Miss::TimedOut);
    assert!(primary.tell(true, &[("a", &node)]).is_empty());
    node.items.pop();
    for _ in 0..40 {
        node.report();
        assert!(primary.tell(true, &[("a", &node)]).is_empty());
    }
    let told = primary.tell(false, &[("a", &node)]);
    assert_eq!((told.len(), told[0][0].kind), (1, Kind::Green));

    // A node that is switched off or too old for a report is no fault.
    for miss in [Miss::NoReport, Miss::Unsupported] {
        let mut node = Node::healthy();
        node.miss(miss);
        node.miss(miss);
        assert!(primary.tell(true, &[("b", &node)]).is_empty());
    }
}

#[test]
fn quiet_hours_hold_all_but_a_dead_or_unreachable_node_and_a_failed_repair_and_end_in_one_summary()
{
    let mut primary = Primary::new();
    let ill = |items: &[(&'static str, &'static str, &'static str)]| {
        let mut node = Node::healthy();
        node.items.extend(items);
        node.report();
        node
    };
    let dead = {
        let mut node = Node::healthy();
        node.items = vec![("engine_health", "down", "refused")];
        node.report();
        node
    };
    let failed = ill(&[("repair:web", "down", "repair failed after 3 tries")]);
    let restarting = ill(&[("repair:web", "down", "Ragon restarts it")]);
    let disk = ill(&[("disk:/", "degraded", "filling")]);
    let mut mended = ill(&[("psi", "degraded", "pressure")]);
    let mut gone = Node::healthy();
    gone.miss(Miss::Connection);
    gone.miss(Miss::Connection);
    let nodes = [
        ("dead", &dead),
        ("disk", &disk),
        ("failed", &failed),
        ("gone", &gone),
        ("mended", &mended),
        ("restarting", &restarting),
    ];
    let names = |told: Vec<Vec<Event>>| -> Vec<Vec<String>> {
        let names = |events: Vec<Event>| events.into_iter().map(|e| e.node).collect();
        told.into_iter().map(names).collect()
    };
    assert_eq!(
        names(primary.tell(true, &nodes)),
        [["dead"], ["failed"], ["gone"]]
    );
    assert!(primary.tell(true, &nodes).is_empty());

    mended.items.pop();
    mended.report();
    mended.report();
    assert_eq!(mended.health(), Health::Healthy);
    let nodes = [
        ("dead", &dead),
        ("disk", &disk),
        ("failed", &failed),
        ("gone", &gone),
        ("mended", &mended),
        ("restarting", &restarting),
    ];
    assert_eq!(names(primary.tell(false, &nodes)), [["disk", "restarting"]]);
    assert!(primary.tell(false, &nodes).is_empty());
    for _ in 0..40 {
        mended.report();
    }
    assert!(
        primary.tell(false, &[("mended", &mended)]).is_empty(),
        "nobody heard of its start"
    );
}

#[test]
fn a_state_that_nobody_watches_any_more_is_not_told() {
    let mut primary = Primary::new();
    let mut node = Node::healthy();
    node.items = vec![("engine_health", "down", "refused")];
    node.report();
    let state = [("a", node.state())];
    primary
        .store
        .save_health_states(node.at, state.into_iter())
        .unwrap();
    for (at, told) in [(node.at + FRESH_SECS + 1, 0), (node.at + FRESH_SECS, 1)] {
        let none = std::iter::empty();
        primary.store.tell_repairs(at, "p", false, none).unwrap();
        let notices = Store::read_notices(&primary.db, 0).unwrap().notices;
        assert_eq!(notices.len(), told);
    }
}

#[test]
fn after_a_restart_the_state_is_old_and_its_incident_goes_on() {
    let mut node = Node::healthy();
    node.items.push(("disk:/", "degraded", "filling"));
    node.report();
    let opened = node.at;
    let mut primary = Primary::new();
    primary.tell(false, &[("a", &node)]);
    let mut watch = Watch::default();
    watch.restore(primary.store.load_health_states().unwrap());
    assert!(watch.state("a").unwrap().stale);
    assert_eq!(watch.state("a").unwrap().health, Health::Degraded);
    node.machine = watch.machines.remove("a").unwrap();
    node.items.pop();
    node.report();
    assert_eq!(node.health(), Health::Degraded, "one good round");
    node.items.push(("disk:/", "degraded", "filling"));
    node.report();
    assert_eq!(node.state().incident.as_ref().unwrap().opened, opened);
    assert!(primary.tell(false, &[("a", &node)]).is_empty());
}

/// Admin's Nodes page reads the stored document by these names (`tests/test_fleet_nodes.py`).
#[test]
fn a_stored_state_has_the_fields_the_nodes_page_reads() {
    let text = include_str!("../../tests/fixtures/node-state-v1.json");
    let state: NodeState = serde_json::from_str(text).unwrap();
    assert_eq!(
        serde_json::to_value(&state).unwrap(),
        serde_json::from_str::<Value>(text).unwrap()
    );
}
