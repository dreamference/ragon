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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_only_sees_events_inside_the_window() {
        let mut c = Counters::default();
        for t in [0, 100, 3_000, 3_500] {
            assert!(c.add(Kind::AddrRequest, "a", t, 10));
        }
        assert_eq!(c.count(Kind::AddrRequest, "a", 3_600, HOUR), 3);
        assert_eq!(c.count(Kind::AddrRequest, "a", 3_600, DAY), 4);
        assert_eq!(c.count(Kind::AddrRequest, "b", 3_600, DAY), 0);
        assert_eq!(c.count(Kind::AddrClaim, "a", 3_600, DAY), 0);
        // A clock behind the events does not underflow.
        assert_eq!(c.count(Kind::AddrRequest, "a", 0, HOUR), 4);
    }

    #[test]
    fn a_full_table_refuses_a_new_subject_but_not_a_known_one() {
        let mut c = Counters::default();
        assert!(c.add(Kind::KeyRequest, "k1", 0, 2));
        assert!(c.add(Kind::KeyRequest, "k2", 0, 2));
        assert!(!c.add(Kind::KeyRequest, "k3", 10, 2));
        assert!(c.add(Kind::KeyRequest, "k1", 10, 2));
        // The same subject under another kind is a new entry.
        assert!(!c.add(Kind::AddrClaim, "k1", 10, 2));
        assert_eq!(c.subjects(), 2);
    }

    #[test]
    fn a_full_table_makes_room_by_dropping_day_old_subjects() {
        let mut c = Counters::default();
        assert!(c.add(Kind::AddrRequest, "old", 0, 1));
        assert!(!c.add(Kind::AddrRequest, "new", DAY - 1, 1));
        assert!(c.add(Kind::AddrRequest, "new", DAY, 1));
        assert_eq!(c.subjects(), 1);
        assert_eq!(c.count(Kind::AddrRequest, "old", DAY, DAY), 0);
    }

    #[test]
    fn one_subject_keeps_at_most_8192_events() {
        let mut c = Counters::default();
        for _ in 0..8192 {
            assert!(c.add(Kind::AddrFailure, "a", 5, 10));
        }
        assert!(!c.add(Kind::AddrFailure, "a", 5, 10));
        assert_eq!(c.count(Kind::AddrFailure, "a", 5, DAY), 8192);
        assert!(c.add(Kind::AddrFailure, "a", 5 + DAY, 10));
    }

    #[test]
    fn gc_drops_empty_subjects_and_keeps_live_ones() {
        let mut c = Counters::default();
        c.add(Kind::AddrRequest, "a", 0, 10);
        c.add(Kind::AddrRequest, "b", DAY - 1, 10);
        c.gc(DAY);
        assert_eq!(c.subjects(), 1);
        assert_eq!(c.count(Kind::AddrRequest, "b", DAY, DAY), 1);
    }

    #[test]
    fn the_defaults_are_the_documented_ones() {
        let d = LimitConfig::default();
        assert_eq!((d.addr_requests_per_hour, d.addr_claims_per_day, d.addr_failures_per_day), (60, 5, 10));
        assert_eq!((d.key_requests_per_hour, d.max_names_per_key, d.max_subjects), (20, 3, 100_000));
    }
}
