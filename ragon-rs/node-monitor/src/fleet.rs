//! The primary's model-port round (FLEET_MONITORING §5.9, FQ12).

use crate::fleet_config::fleet_enabled;
use crate::host::{Host, ModelResponse, RealHost};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

const MODEL_INTERVAL: Duration = Duration::from_secs(60);
const RESOLVE_INTERVAL: Duration = Duration::from_secs(3600);
const MODEL_TIMEOUT: Duration = Duration::from_secs(3);
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(10);
const ROUND_TIMEOUT: Duration = Duration::from_secs(RESOLVE_TIMEOUT.as_secs() + 15);
const PAIRING_RESOLVER: &str = "import sys; from dreamference.node.node_pairing import NodePairing; print(NodePairing.model_probe_address(sys.argv[1]) or '')";
const UNREACHABLE_AFTER: u8 = 3;

/// Read-only I/O for the paired nodes the primary watches.
pub trait FleetHost {
    /// Resolve a pairing by stable node ID, using the pairing resolver and the node's model port.
    fn resolve(&self, node: &str, timeout: Duration) -> Option<SocketAddr>;

    /// Monotonic time on the same clock used for scheduling the round.
    fn now(&self) -> Duration;

    /// Read directly from the supplied model endpoint within the timeout.
    fn model_get(
        &self,
        address: SocketAddr,
        path: &str,
        timeout: Duration,
    ) -> io::Result<ModelResponse>;
}

/// The service's fleet I/O. Only a fallback lookup starts the installed pairing resolver.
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
    fn resolve(&self, node: &str, timeout: Duration) -> Option<SocketAddr> {
        let result = self
            .host
            .run(&self.python, &["-c", PAIRING_RESOLVER, node], timeout)
            .ok()?;
        if !result.success {
            return None;
        }
        result.stdout.trim().parse().ok()
    }

    fn now(&self) -> Duration {
        self.start.elapsed()
    }

    fn model_get(
        &self,
        address: SocketAddr,
        path: &str,
        timeout: Duration,
    ) -> io::Result<ModelResponse> {
        self.host.model_get(address, path, timeout)
    }
}

/// The first model's identity and context, with the running and waiting requests when available.
#[derive(Debug, PartialEq)]
pub struct ModelReading {
    pub id: String,
    pub context: u64,
    pub load: Option<f64>,
}

/// The primary's current view of a paired node's model port.
#[derive(Debug, Default)]
pub struct NodeReach {
    last_good: Option<SocketAddr>,
    candidate: Option<SocketAddr>,
    last_lookup: Option<Duration>,
    failed_rounds: u8,
    model: Option<ModelReading>,
}

impl NodeReach {
    pub fn last_good_address(&self) -> Option<SocketAddr> {
        self.last_good
    }

    pub fn unreachable(&self) -> bool {
        self.failed_rounds == UNREACHABLE_AFTER
    }

    pub fn model(&self) -> Option<&ModelReading> {
        self.model.as_ref()
    }

    /// Return false when the round ran out of time before a reach result could be recorded.
    fn sample(&mut self, deadline: Duration, node: &str, host: &dyn FleetHost) -> bool {
        // Once discovery finds a replacement, give it the first attempt next round.
        let tried = [self.candidate, self.last_good];
        let mut answer = tried.into_iter().flatten().find_map(|address| {
            probe_model(host, deadline, node, address).map(|model| (address, model))
        });
        let lookup_time = host.now();
        if answer.is_none()
            && self
                .last_lookup
                .is_none_or(|last| lookup_time.saturating_sub(last) >= RESOLVE_INTERVAL)
        {
            if remaining(host, deadline) < RESOLVE_TIMEOUT {
                return false;
            }
            // Charge every actual lookup, including those that time out.
            self.last_lookup = Some(lookup_time);
            if let Some(address) = host.resolve(node, RESOLVE_TIMEOUT) {
                if Some(address) != self.last_good {
                    self.candidate = Some(address);
                }
                if !tried.contains(&Some(address)) {
                    answer =
                        probe_model(host, deadline, node, address).map(|model| (address, model));
                }
            }
        }

        if let Some((address, model)) = answer {
            self.last_good = Some(address);
            self.candidate = None;
            self.failed_rounds = 0;
            self.model = Some(model);
        } else if remaining(host, deadline).is_zero() {
            return false;
        } else {
            self.failed_rounds = (self.failed_rounds + 1).min(UNREACHABLE_AFTER);
            self.model = None;
        }
        true
    }
}

/// State for the watched pairings, keyed by stable node ID.
#[derive(Default)]
pub struct Fleet {
    next_round: Duration,
    nodes: BTreeMap<String, NodeReach>,
    resume_at: Option<String>,
}

impl Fleet {
    pub fn due(&self, now: Duration) -> bool {
        now >= self.next_round
    }

    /// Sample the current remote pairings when due. Rotate after a budget-limited round.
    pub fn tick(&mut self, now: Duration, paired: &[&str], host: &dyn FleetHost) {
        if !self.due(now) {
            return;
        }
        self.next_round = now.saturating_add(MODEL_INTERVAL);
        let deadline = now.saturating_add(ROUND_TIMEOUT);
        let paired: BTreeSet<_> = paired.iter().copied().collect();
        self.nodes.retain(|node, _| paired.contains(node.as_str()));
        let start = self.resume_at.take().unwrap_or_default();
        for node in paired
            .range(start.as_str()..)
            .chain(paired.range(..start.as_str()))
        {
            let reach = self.nodes.entry((*node).to_owned()).or_default();
            if remaining(host, deadline) < MODEL_TIMEOUT || !reach.sample(deadline, node, host) {
                // A skipped probe is unknown and supplies no new reach evidence.
                reach.model = None;
                self.resume_at.get_or_insert_with(|| (*node).to_owned());
            }
        }
    }

    pub fn node(&self, node: &str) -> Option<&NodeReach> {
        self.nodes.get(node)
    }
}

fn remaining(host: &dyn FleetHost, deadline: Duration) -> Duration {
    deadline.saturating_sub(host.now())
}

fn probe_model(
    host: &dyn FleetHost,
    deadline: Duration,
    node: &str,
    address: SocketAddr,
) -> Option<ModelReading> {
    let reply = model_reply(host, deadline, node, address, "/v1/models")?;
    let models: Value = serde_json::from_str(&reply).ok()?;
    let model = models.get("data")?.as_array()?.first()?;
    let id = model.get("id")?.as_str()?.to_owned();
    let context = model
        .get("max_model_len")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    // The verified model listing is enough to count as reachable if metrics are unavailable.
    let load =
        model_reply(host, deadline, node, address, "/metrics").map(|body| request_load(&body));
    Some(ModelReading { id, context, load })
}

fn model_reply(
    host: &dyn FleetHost,
    deadline: Duration,
    node: &str,
    address: SocketAddr,
    path: &str,
) -> Option<String> {
    let timeout = remaining(host, deadline).min(MODEL_TIMEOUT);
    if timeout.is_zero() {
        return None;
    }
    let ModelResponse { node_id, response } = host.model_get(address, path, timeout).ok()?;
    (node_id.as_deref() == Some(node) && (200..300).contains(&response.status))
        .then_some(response.body)
}

fn request_load(metrics: &str) -> f64 {
    metrics
        .lines()
        .filter_map(|line| {
            let (series, value) = line.trim().rsplit_once(char::is_whitespace)?;
            let name = series.split('{').next()?;
            match name {
                "sglang:num_running_reqs"
                | "sglang:num_queue_reqs"
                | "vllm:num_requests_running"
                | "vllm:num_requests_waiting" => {
                    value.parse::<f64>().ok().filter(|value| value.is_finite())
                }
                _ => None,
            }
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::HttpResponse;
    use std::cell::{Cell, RefCell};
    use std::net::Ipv4Addr;

    const PAIR: &str = "node-a";
    const OTHER: &str = "node-b";

    #[derive(Default)]
    struct PausedClock(Cell<Duration>);

    impl PausedClock {
        fn advance(&self, seconds: u64) {
            self.0.set(self.0.get() + Duration::from_secs(seconds));
        }

        fn tick(&self, fleet: &mut Fleet, paired: &[&str], host: &FakeHost) {
            host.clock.set(self.0.get());
            fleet.tick(self.0.get(), paired, host);
            self.0.set(host.clock.get());
        }
    }

    #[derive(Default)]
    struct FakeHost {
        discovered: RefCell<BTreeMap<&'static str, SocketAddr>>,
        answering: RefCell<BTreeMap<SocketAddr, &'static str>>,
        clock: Cell<Duration>,
        resolve_delay: Cell<Duration>,
        model_delay: Cell<Duration>,
        metrics: Cell<Option<&'static str>>,
        lookups: RefCell<Vec<String>>,
        reads: RefCell<Vec<(SocketAddr, String)>>,
    }

    impl FleetHost for FakeHost {
        fn now(&self) -> Duration {
            self.clock.get()
        }

        fn resolve(&self, node: &str, timeout: Duration) -> Option<SocketAddr> {
            self.lookups.borrow_mut().push(node.to_owned());
            let delay = self.resolve_delay.get();
            self.clock.set(self.clock.get() + delay.min(timeout));
            if delay >= timeout {
                return None;
            }
            self.discovered.borrow().get(node).copied()
        }

        fn model_get(
            &self,
            address: SocketAddr,
            path: &str,
            timeout: Duration,
        ) -> io::Result<ModelResponse> {
            assert!(timeout <= MODEL_TIMEOUT);
            self.reads.borrow_mut().push((address, path.to_owned()));
            let delay = self.model_delay.get();
            self.clock.set(self.clock.get() + delay.min(timeout));
            if delay >= timeout {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let node_id = self
                .answering
                .borrow()
                .get(&address)
                .copied()
                .ok_or(io::ErrorKind::TimedOut)?;
            let body = match path {
                "/v1/models" => r#"{"data":[{"id":"model","max_model_len":4096}]}"#,
                "/metrics" => self.metrics.get().ok_or(io::ErrorKind::TimedOut)?,
                _ => panic!("unexpected probe path: {path}"),
            };
            Ok(ModelResponse {
                node_id: Some(node_id.to_owned()),
                response: HttpResponse {
                    status: 200,
                    body: body.to_owned(),
                    elapsed: delay,
                },
            })
        }
    }

    fn endpoint(port: u16) -> SocketAddr {
        (Ipv4Addr::LOCALHOST, port).into()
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
    fn only_three_consecutive_minute_rounds_make_a_node_unreachable() {
        let clock = PausedClock::default();
        let host = FakeHost::default();
        let mut fleet = Fleet::default();
        let address = endpoint(8000);
        host.discovered.borrow_mut().insert(PAIR, address);
        host.answering.borrow_mut().insert(address, PAIR);
        clock.tick(&mut fleet, &[PAIR], &host);
        host.answering.borrow_mut().clear();

        for (elapsed, expected_failures) in [(59, 0), (1, 1), (60, 2), (60, 3)] {
            clock.advance(elapsed);
            // A duplicate pairing in the inputs is still one sample in this round.
            clock.tick(&mut fleet, &[PAIR, PAIR], &host);
            let reach = fleet.node(PAIR).unwrap();
            assert_eq!(reach.failed_rounds, expected_failures);
            assert_eq!(reach.unreachable(), expected_failures == 3);
            assert_eq!(reach.last_good_address(), Some(address));
        }
        assert_eq!(*host.lookups.borrow(), [PAIR]);

        host.answering.borrow_mut().insert(address, PAIR);
        clock.advance(60);
        clock.tick(&mut fleet, &[PAIR], &host);
        assert!(!fleet.node(PAIR).unwrap().unreachable());

        host.answering.borrow_mut().clear();
        clock.advance(600);
        clock.tick(&mut fleet, &[PAIR], &host);
        assert_eq!(fleet.node(PAIR).unwrap().failed_rounds, 1);
    }

    #[test]
    fn never_resolves_a_good_address_and_adopts_a_replacement_after_failure() {
        let clock = PausedClock::default();
        let host = FakeHost::default();
        let mut fleet = Fleet::default();
        let old = endpoint(8000);
        let new = endpoint(8001);
        host.discovered.borrow_mut().insert(PAIR, old);
        host.answering.borrow_mut().insert(old, PAIR);
        clock.tick(&mut fleet, &[PAIR], &host);

        host.discovered.borrow_mut().insert(PAIR, new);
        clock.advance(3600);
        clock.tick(&mut fleet, &[PAIR], &host);
        assert_eq!(*host.lookups.borrow(), [PAIR]);
        assert_eq!(fleet.node(PAIR).unwrap().last_good_address(), Some(old));

        host.answering.borrow_mut().clear();
        clock.advance(60);
        clock.tick(&mut fleet, &[PAIR], &host);
        assert_eq!(*host.lookups.borrow(), [PAIR, PAIR]);
        assert_eq!(fleet.node(PAIR).unwrap().last_good_address(), Some(old));

        host.answering.borrow_mut().insert(new, PAIR);
        clock.advance(60);
        clock.tick(&mut fleet, &[PAIR], &host);
        assert_eq!(*host.lookups.borrow(), [PAIR, PAIR]);
        assert_eq!(fleet.node(PAIR).unwrap().last_good_address(), Some(new));
        assert_eq!(fleet.node(PAIR).unwrap().failed_rounds, 0);
    }

    #[test]
    fn the_new_occupant_of_a_cached_address_does_not_count_as_the_paired_node() {
        let clock = PausedClock::default();
        let host = FakeHost::default();
        let mut fleet = Fleet::default();
        let old = endpoint(8000);
        let new = endpoint(8001);
        host.discovered.borrow_mut().insert(PAIR, old);
        host.answering.borrow_mut().insert(old, PAIR);
        clock.tick(&mut fleet, &[PAIR], &host);

        host.discovered.borrow_mut().insert(PAIR, new);
        host.answering.borrow_mut().insert(old, OTHER);
        clock.advance(3600);
        clock.tick(&mut fleet, &[PAIR], &host);
        let reach = fleet.node(PAIR).unwrap();
        assert_eq!(reach.last_good_address(), Some(old));
        assert_eq!(reach.failed_rounds, 1);
        assert!(reach.model().is_none());
        assert_eq!(*host.lookups.borrow(), [PAIR, PAIR]);

        host.answering.borrow_mut().insert(new, PAIR);
        clock.advance(60);
        clock.tick(&mut fleet, &[PAIR], &host);
        assert_eq!(fleet.node(PAIR).unwrap().last_good_address(), Some(new));
        assert_eq!(fleet.node(PAIR).unwrap().failed_rounds, 0);
        assert_eq!(*host.lookups.borrow(), [PAIR, PAIR]);
    }

    #[test]
    fn a_slow_resolver_cannot_spend_a_minute_or_delay_a_healthy_pairing() {
        let clock = PausedClock::default();
        let host = FakeHost::default();
        let mut fleet = Fleet::default();
        let address = endpoint(8000);
        host.discovered.borrow_mut().insert(OTHER, address);
        host.answering.borrow_mut().insert(address, OTHER);
        clock.tick(&mut fleet, &[OTHER], &host);

        clock.advance(60);
        host.resolve_delay.set(Duration::from_secs(60));
        clock.tick(&mut fleet, &[PAIR, OTHER], &host);
        assert_eq!(clock.0.get(), MODEL_INTERVAL + RESOLVE_TIMEOUT);
        assert_eq!(fleet.node(PAIR).unwrap().failed_rounds, 1);
        assert!(fleet.node(OTHER).unwrap().model().is_some());
        assert_eq!(*host.lookups.borrow(), [OTHER, PAIR]);
    }

    #[test]
    fn the_round_caps_many_slow_model_endpoints_and_resumes_with_the_skipped_nodes() {
        let clock = PausedClock::default();
        let host = FakeHost::default();
        let mut fleet = Fleet::default();
        let names: Vec<_> = (0..50).map(|index| format!("node-{index:02}")).collect();
        let paired: Vec<_> = names.iter().map(String::as_str).collect();
        for (index, node) in names.iter().enumerate() {
            fleet.nodes.insert(
                node.clone(),
                NodeReach {
                    last_good: Some(endpoint(8000 + index as u16)),
                    last_lookup: Some(Duration::ZERO),
                    failed_rounds: 2,
                    ..NodeReach::default()
                },
            );
        }
        host.model_delay.set(Duration::from_secs(5));
        clock.tick(&mut fleet, &paired, &host);
        assert!(clock.0.get() <= ROUND_TIMEOUT);
        assert_eq!(
            host.reads.borrow().len(),
            (ROUND_TIMEOUT.as_secs() / MODEL_TIMEOUT.as_secs()) as usize
        );
        assert!(fleet.node("node-00").unwrap().unreachable());
        assert!(!fleet.node("node-08").unwrap().unreachable());
        assert_eq!(fleet.node("node-08").unwrap().failed_rounds, 2);

        host.reads.borrow_mut().clear();
        clock.advance(MODEL_INTERVAL.as_secs() - clock.0.get().as_secs());
        clock.tick(&mut fleet, &paired, &host);
        assert_eq!(host.reads.borrow()[0].0, endpoint(8008));
        assert!(fleet.node("node-08").unwrap().unreachable());
        assert!(clock.0.get() <= MODEL_INTERVAL + ROUND_TIMEOUT);
    }

    #[test]
    fn failed_lookups_are_limited_independently_for_each_pairing() {
        let clock = PausedClock::default();
        let host = FakeHost::default();
        let mut fleet = Fleet::default();
        clock.tick(&mut fleet, &[PAIR], &host);
        clock.advance(60);
        clock.tick(&mut fleet, &[PAIR, OTHER], &host);
        clock.advance(3540);
        clock.tick(&mut fleet, &[PAIR, OTHER], &host);
        assert_eq!(*host.lookups.borrow(), [PAIR, OTHER, PAIR]);
        clock.advance(60);
        clock.tick(&mut fleet, &[OTHER], &host);
        assert_eq!(*host.lookups.borrow(), [PAIR, OTHER, PAIR, OTHER]);
        assert!(fleet.node(PAIR).is_none());
    }

    #[test]
    fn model_and_load_come_from_the_open_port_and_load_can_be_unavailable() {
        let clock = PausedClock::default();
        let host = FakeHost::default();
        let mut fleet = Fleet::default();
        let address = endpoint(8000);
        host.discovered.borrow_mut().insert(PAIR, address);
        host.answering.borrow_mut().insert(address, PAIR);
        host.metrics.set(Some(
            "sglang:num_running_reqs{worker=\"part one\"} 2\nsglang:num_queue_reqs 3\n",
        ));
        clock.tick(&mut fleet, &[PAIR], &host);
        assert_eq!(
            fleet.node(PAIR).unwrap().model(),
            Some(&ModelReading {
                id: "model".to_owned(),
                context: 4096,
                load: Some(5.0),
            }),
        );

        host.metrics.set(None);
        clock.advance(60);
        clock.tick(&mut fleet, &[PAIR], &host);
        let reach = fleet.node(PAIR).unwrap();
        assert_eq!(reach.model().unwrap().load, None);
        assert_eq!(reach.failed_rounds, 0);
        assert_eq!(*host.lookups.borrow(), [PAIR]);
    }
}
