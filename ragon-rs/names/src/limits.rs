//! The abuse counters (§13): per address, kept 24 hours in memory only, and per key. Nothing here
//! is written to disk and nothing records what a request said; a counter is a list of times.

use std::collections::HashMap;
use std::net::IpAddr;

pub const DAY: u64 = 86_400;
pub const HOUR: u64 = 3_600;

#[derive(Debug, Clone, Copy)]
pub struct LimitConfig {
    /// Requests of any kind per address per hour.
    pub addr_requests_per_hour: usize,
    /// Accepted or tried claims per address per 24 hours.
    pub addr_claims_per_day: usize,
    /// Refused requests (bad signature, bad shape) per address per 24 hours; past it the address is blocked.
    pub addr_failures_per_day: usize,
    /// Signed operations per key per hour.
    pub key_requests_per_hour: usize,
    /// Names one key may hold at once.
    pub max_names_per_key: usize,
    /// Distinct subjects tracked at once; past it a new subject is refused (memory bound).
    pub max_subjects: usize,
}

impl Default for LimitConfig {
    fn default() -> Self {
        LimitConfig {
            addr_requests_per_hour: 60,
            addr_claims_per_day: 5,
            addr_failures_per_day: 10,
            key_requests_per_hour: 20,
            max_names_per_key: 3,
            max_subjects: 100_000,
        }
    }
}

/// The key an address is counted under: an IPv6 address by its /64 (one host owns 2^64 of them),
/// an IPv4-mapped IPv6 address as the IPv4 address it carries.
pub fn addr_key(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(a) => a.to_string(),
        IpAddr::V6(a) => match a.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let mut o = a.octets();
                o[8..].fill(0);
                format!("{}/64", std::net::Ipv6Addr::from(o))
            }
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    AddrRequest,
    AddrClaim,
    AddrFailure,
    KeyRequest,
}

#[derive(Default)]
pub struct Counters {
    events: HashMap<(Kind, String), Vec<u64>>,
}

impl Counters {
    fn prune(list: &mut Vec<u64>, now: u64) {
        list.retain(|t| now.saturating_sub(*t) < DAY);
    }

    /// How many events of `kind` for `subject` fall inside `window` seconds.
    pub fn count(&self, kind: Kind, subject: &str, now: u64, window: u64) -> usize {
        self.events
            .get(&(kind, subject.to_string()))
            .map_or(0, |l| l.iter().filter(|t| now.saturating_sub(**t) < window).count())
    }

    /// Records one event. Returns false when the table is full and the subject is new.
    pub fn add(&mut self, kind: Kind, subject: &str, now: u64, max_subjects: usize) -> bool {
        if kind != Kind::AddrRequest && !self.events.contains_key(&(kind, subject.to_string())) {
            // Protected counters (claim, failure, key) may never take the last slots: the reserve
            // stays for request logs, so request accounting (and health) keeps working.
            let cap = max_subjects.saturating_sub(Self::request_reserve(max_subjects));
            if self.protected() >= cap {
                self.gc(now);
                if self.protected() >= cap {
                    return false;
                }
            }
        }
        if self.events.len() >= max_subjects && !self.events.contains_key(&(kind, subject.to_string())) {
            self.gc(now);
            if self.events.len() >= max_subjects {
                // A request-rate log is a throttle, not a record of abuse, so it is the disposable
                // entry: when the table is full, the oldest request logs make room for any new
                // counter (a request log of its own, or the claim, failure and key counters a
                // request needs accounted before it proceeds). When no request log remains to
                // evict, the add fails and the caller fails closed.
                if !self.evict_oldest_requests(max_subjects) {
                    return false;
                }
            }
        }
        let list = self.events.entry((kind, subject.to_string())).or_default();
        Self::prune(list, now);
        list.push(now);
        true
    }

    /// Slots kept for request logs: an eighth of the table, at least one.
    pub fn request_reserve(max_subjects: usize) -> usize {
        (max_subjects / 8).max(1)
    }

    fn protected(&self) -> usize {
        self.events.keys().filter(|(k, _)| *k != Kind::AddrRequest).count()
    }

    fn evict_oldest_requests(&mut self, max_subjects: usize) -> bool {
        let mut by_age: Vec<(u64, String)> = self
            .events
            .iter()
            .filter(|((k, _), _)| *k == Kind::AddrRequest)
            .map(|((_, s), l)| (l.last().copied().unwrap_or(0), s.clone()))
            .collect();
        by_age.sort_unstable();
        for (_, subject) in by_age.into_iter().take((max_subjects / 16).max(1)) {
            self.events.remove(&(Kind::AddrRequest, subject));
        }
        self.events.len() < max_subjects
    }

    /// Drops every counter older than 24 hours.
    pub fn gc(&mut self, now: u64) {
        self.events.retain(|_, l| {
            Self::prune(l, now);
            !l.is_empty()
        });
    }

    pub fn subjects(&self) -> usize {
        self.events.len()
    }
}
