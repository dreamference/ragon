//! The primary's model-port round (FLEET_MONITORING §5.9, FQ12).

use crate::host::HttpResponse;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::SocketAddr;
use std::time::Duration;

const MODEL_INTERVAL: Duration = Duration::from_secs(60);
const RESOLVE_INTERVAL: Duration = Duration::from_secs(3600);
const MODEL_TIMEOUT: Duration = Duration::from_secs(3);
const UNREACHABLE_AFTER: u8 = 3;

/// Read-only I/O for the paired nodes the primary watches.
pub trait FleetHost {
    /// Resolve a pairing by stable node ID, using the pairing resolver and the node's model port.
    fn resolve(&self, node: &str) -> Option<SocketAddr>;

    /// Read directly from the supplied model endpoint within the timeout.
    fn model_get(
        &self,
        address: SocketAddr,
        path: &str,
        timeout: Duration,
    ) -> io::Result<HttpResponse>;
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

    fn sample(&mut self, now: Duration, node: &str, host: &dyn FleetHost) {
        let mut answer = self
            .last_good
            .and_then(|address| probe_model(host, address).map(|model| (address, model)));
        if answer.is_none()
            && self
                .last_lookup
                .is_none_or(|last| now.saturating_sub(last) >= RESOLVE_INTERVAL)
        {
            // Charge the lookup even when it fails. Try an unchanged address once per round.
            self.last_lookup = Some(now);
            answer = host
                .resolve(node)
                .filter(|address| Some(*address) != self.last_good)
                .and_then(|address| probe_model(host, address).map(|model| (address, model)));
        }

        if let Some((address, model)) = answer {
            self.last_good = Some(address);
            self.failed_rounds = 0;
            self.model = Some(model);
        } else {
            self.failed_rounds = (self.failed_rounds + 1).min(UNREACHABLE_AFTER);
            self.model = None;
        }
    }
}

/// State for the watched pairings, keyed by stable node ID.
#[derive(Default)]
pub struct Fleet {
    next_round: Duration,
    nodes: BTreeMap<String, NodeReach>,
}

impl Fleet {
    /// Sample the current set of remote pairings when due. Time is monotonic, supplied by the
    /// caller. If a tick is late, sample once and schedule the next round a minute from now.
    pub fn tick(&mut self, now: Duration, paired: &[&str], host: &dyn FleetHost) {
        if now < self.next_round {
            return;
        }
        self.next_round = now.saturating_add(MODEL_INTERVAL);
        let paired: BTreeSet<_> = paired.iter().copied().collect();
        self.nodes.retain(|node, _| paired.contains(node.as_str()));
        for node in paired {
            self.nodes
                .entry(node.to_owned())
                .or_default()
                .sample(now, node, host);
        }
    }

    pub fn node(&self, node: &str) -> Option<&NodeReach> {
        self.nodes.get(node)
    }
}

fn probe_model(host: &dyn FleetHost, address: SocketAddr) -> Option<ModelReading> {
    let reply = host.model_get(address, "/v1/models", MODEL_TIMEOUT).ok()?;
    if !(200..300).contains(&reply.status) {
        return None;
    }
    let models: Value = serde_json::from_str(&reply.body).ok()?;
    let model = models.get("data")?.as_array()?.first()?;
    let id = model.get("id")?.as_str()?.to_owned();
    let context = model
        .get("max_model_len")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    // A missing metrics endpoint makes the load unknown. The model port still answered.
    let load = host
        .model_get(address, "/metrics", MODEL_TIMEOUT)
        .ok()
        .filter(|reply| (200..300).contains(&reply.status))
        .map(|reply| request_load(&reply.body));
    Some(ModelReading { id, context, load })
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
            fleet.tick(self.0.get(), paired, host);
        }
    }

    #[derive(Default)]
    struct FakeHost {
        discovered: RefCell<BTreeMap<&'static str, SocketAddr>>,
        answering: RefCell<BTreeSet<SocketAddr>>,
        metrics: Cell<Option<&'static str>>,
        lookups: RefCell<Vec<String>>,
        reads: RefCell<Vec<(SocketAddr, String)>>,
    }

    impl FleetHost for FakeHost {
        fn resolve(&self, node: &str) -> Option<SocketAddr> {
            self.lookups.borrow_mut().push(node.to_owned());
            self.discovered.borrow().get(node).copied()
        }

        fn model_get(
            &self,
            address: SocketAddr,
            path: &str,
            timeout: Duration,
        ) -> io::Result<HttpResponse> {
            assert_eq!(timeout, MODEL_TIMEOUT);
            self.reads.borrow_mut().push((address, path.to_owned()));
            if !self.answering.borrow().contains(&address) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let body = match path {
                "/v1/models" => r#"{"data":[{"id":"model","max_model_len":4096}]}"#,
                "/metrics" => self.metrics.get().ok_or(io::ErrorKind::TimedOut)?,
                _ => panic!("unexpected probe path: {path}"),
            };
            Ok(HttpResponse {
                status: 200,
                body: body.to_owned(),
                elapsed: Duration::ZERO,
            })
        }
    }

    fn endpoint(port: u16) -> SocketAddr {
        (Ipv4Addr::LOCALHOST, port).into()
    }

    #[test]
    fn only_three_consecutive_minute_rounds_make_a_node_unreachable() {
        let clock = PausedClock::default();
        let host = FakeHost::default();
        let mut fleet = Fleet::default();
        let address = endpoint(8000);
        host.discovered.borrow_mut().insert(PAIR, address);
        host.answering.borrow_mut().insert(address);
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

        host.answering.borrow_mut().insert(address);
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
        host.answering.borrow_mut().insert(old);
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

        host.answering.borrow_mut().insert(new);
        clock.advance(3599);
        clock.tick(&mut fleet, &[PAIR], &host);
        assert_eq!(*host.lookups.borrow(), [PAIR, PAIR]);
        clock.advance(60);
        clock.tick(&mut fleet, &[PAIR], &host);
        assert_eq!(*host.lookups.borrow(), [PAIR, PAIR, PAIR]);
        assert_eq!(fleet.node(PAIR).unwrap().last_good_address(), Some(new));
        assert_eq!(fleet.node(PAIR).unwrap().failed_rounds, 0);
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
        host.answering.borrow_mut().insert(address);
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
