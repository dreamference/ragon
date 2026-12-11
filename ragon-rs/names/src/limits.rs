//! The abuse counters (§13): per address, kept 24 hours in memory only, and per key. Nothing here
//! is written to disk and nothing records what a request said; a counter is a list of times.

use std::collections::HashMap;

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
        if self.events.len() >= max_subjects && !self.events.contains_key(&(kind, subject.to_string())) {
            self.gc(now);
            if self.events.len() >= max_subjects {
                return false;
            }
        }
        let list = self.events.entry((kind, subject.to_string())).or_default();
        Self::prune(list, now);
        if list.len() >= 8192 { return false; }
        list.push(now);
        true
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
