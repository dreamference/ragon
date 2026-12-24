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
    /// Distinct subjects tracked at once (memory bound); past it the oldest request logs make room,
    /// and a new subject that still has no slot is refused.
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
    /// Entries of every kind but `AddrRequest`, kept in step with `events` on insertion and
    /// expiry so the capacity check is O(1), not a scan of the table on every new subject.
    protected: usize,
    /// The last second a full expiry sweep ran; entries live a day, so a second sweep in the
    /// same second frees nothing and a saturated table cannot be made to rescan on every request.
    last_gc: Option<u64>,
    #[cfg(test)]
    sweeps: usize,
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

    /// Slots kept for request logs: an eighth of the table, at least one.
    pub fn request_reserve(max_subjects: usize) -> usize {
        (max_subjects / 8).max(1)
    }

    /// Slots kept for the address failure counters on top of the request reserve: an eighth of
    /// the table (none for a table under eight), so claim and key counters cannot crowd out the
    /// accounting of a refused request.
    pub fn failure_reserve(max_subjects: usize) -> usize {
        max_subjects / 8
    }

    /// The most entries of `kind` (all protected kinds together) the table may hold.
    fn cap(kind: Kind, max_subjects: usize) -> usize {
        let base = max_subjects.saturating_sub(Self::request_reserve(max_subjects));
        if kind == Kind::AddrFailure { base } else { base.saturating_sub(Self::failure_reserve(max_subjects)) }
    }

    /// True when a counter of `kind` for `subject` can be recorded now: it exists already, or
    /// there is a slot for it (a sweep of expired counters is tried first). Does not record.
    pub fn admit(&mut self, kind: Kind, subject: &str, now: u64, max_subjects: usize) -> bool {
        if self.events.contains_key(&(kind, subject.to_string())) {
            return true;
        }
        if kind != Kind::AddrRequest {
            // Protected counters (claim, failure, key) may never take the reserved slots: the
            // reserve stays for request logs, so request accounting (and health) keeps working.
            let cap = Self::cap(kind, max_subjects);
            if self.protected >= cap {
                self.gc_if_due(now);
                if self.protected >= cap {
                    return false;
                }
            }
        }
        true
    }

    /// Records one event. Returns false when the table is full and the subject is new.
    pub fn add(&mut self, kind: Kind, subject: &str, now: u64, max_subjects: usize) -> bool {
        if !self.admit(kind, subject, now, max_subjects) {
            return false;
        }
        let key = (kind, subject.to_string());
        if self.events.len() >= max_subjects && !self.events.contains_key(&key) {
            self.gc_if_due(now);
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
        let is_new = !self.events.contains_key(&key);
        let list = self.events.entry(key).or_default();
        Self::prune(list, now);
        if list.len() >= 8192 {
            return false;
        }
        list.push(now);
        if is_new && kind != Kind::AddrRequest {
            self.protected += 1;
        }
        true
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

    /// Drops every counter older than 24 hours, unless a sweep already ran at this second.
    pub fn gc_if_due(&mut self, now: u64) {
        if self.last_gc != Some(now) {
            self.gc(now);
        }
    }

    /// Drops every counter older than 24 hours.
    pub fn gc(&mut self, now: u64) {
        self.last_gc = Some(now);
        #[cfg(test)]
        {
            self.sweeps += 1;
        }
        let mut protected = 0;
        self.events.retain(|(k, _), l| {
            Self::prune(l, now);
            let keep = !l.is_empty();
            if keep && *k != Kind::AddrRequest {
                protected += 1;
            }
            keep
        });
        self.protected = protected;
    }

    pub fn subjects(&self) -> usize {
        self.events.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn real_protected(c: &Counters) -> usize {
        c.events.keys().filter(|(k, _)| *k != Kind::AddrRequest).count()
    }

    #[test]
    fn the_protected_count_follows_insertion_eviction_and_expiry() {
        let mut c = Counters::default();
        for i in 0..40 {
            assert!(c.add(Kind::AddrRequest, &format!("r{i}"), 10, 64));
        }
        for i in 0..5 {
            assert!(c.add(Kind::KeyRequest, &format!("k{i}"), 10, 64));
            assert!(c.add(Kind::KeyRequest, &format!("k{i}"), 11, 64)); // same subject: no new entry
        }
        assert!(c.add(Kind::AddrFailure, "f", 10, 64));
        assert_eq!(c.protected, 6);
        assert_eq!(c.protected, real_protected(&c));
        // Request logs evicted at capacity do not move the protected count.
        for i in 0..200 {
            c.add(Kind::AddrRequest, &format!("x{i}"), 12, 64);
        }
        assert_eq!(c.protected, real_protected(&c));
        // Expiry (pruning) of the protected counters brings it back down.
        c.gc(10 + DAY + 1);
        assert_eq!(c.protected, 0);
        assert_eq!(c.protected, real_protected(&c));
    }

    #[test]
    fn a_full_protected_table_is_not_rescanned_for_every_new_subject() {
        // 50 refusals in one second at capacity: the sweep ran once, and the count is exact.
        let mut c = Counters::default();
        let max = 16;
        let cap = Counters::cap(Kind::KeyRequest, max);
        for i in 0..cap {
            assert!(c.add(Kind::KeyRequest, &format!("k{i}"), 5, max));
        }
        for i in 0..50 {
            assert!(!c.add(Kind::KeyRequest, &format!("n{i}"), 6, max));
        }
        assert_eq!((c.last_gc, c.sweeps), (Some(6), 1), "one full sweep for 50 refusals in one second");
        // A periodic sweep at the same second does not scan again; the next second may, once.
        c.gc_if_due(6);
        assert_eq!(c.sweeps, 1);
        for i in 0..50 {
            assert!(!c.add(Kind::AddrClaim, &format!("c{i}"), 7, max));
        }
        assert_eq!(c.sweeps, 2);
        assert_eq!(c.protected, cap);
        // After expiry the slots are free again and the count is still right.
        assert!(c.add(Kind::KeyRequest, "late", 5 + DAY + 1, max));
        assert_eq!(c.protected, 1);
    }

    #[test]
    fn failure_counters_have_a_reserve_the_other_protected_kinds_cannot_take() {
        let max = 16; // request reserve 2, failure reserve 2
        let mut c = Counters::default();
        let mut i = 0;
        while c.add(Kind::KeyRequest, &format!("k{i}"), 5, max) {
            i += 1;
        }
        assert_eq!(c.protected, max - 2 - 2);
        assert!(!c.add(Kind::AddrClaim, "c", 5, max));
        assert!(c.add(Kind::AddrFailure, "f1", 5, max));
        assert!(c.add(Kind::AddrFailure, "f2", 5, max));
        assert!(!c.add(Kind::AddrFailure, "f3", 5, max)); // the request reserve still stands
        assert!(c.add(Kind::AddrRequest, "health", 5, max));
    }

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
        // Three slots, one of them kept for request logs.
        assert!(c.add(Kind::KeyRequest, "k1", 0, 3));
        assert!(c.add(Kind::KeyRequest, "k2", 0, 3));
        assert!(!c.add(Kind::KeyRequest, "k3", 10, 3));
        assert!(c.add(Kind::KeyRequest, "k1", 10, 3));
        // The same subject under another kind is a new entry.
        assert!(!c.add(Kind::AddrClaim, "k1", 10, 3));
        assert_eq!(c.subjects(), 2);
    }

    #[test]
    fn a_full_table_makes_room_by_dropping_day_old_subjects() {
        let mut c = Counters::default();
        assert!(c.add(Kind::KeyRequest, "old", 0, 2));
        assert!(!c.add(Kind::KeyRequest, "new", DAY - 1, 2));
        assert!(c.add(Kind::KeyRequest, "new", DAY, 2));
        assert_eq!(c.subjects(), 1);
        assert_eq!(c.count(Kind::KeyRequest, "old", DAY, DAY), 0);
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

    #[test]
    fn an_address_is_counted_by_its_v6_prefix_or_its_v4_address() {
        let k = |s: &str| addr_key(s.parse().unwrap());
        assert_eq!(k("2001:db8:1:2::1"), k("2001:db8:1:2:ffff::9"));
        assert_ne!(k("2001:db8:1:2::1"), k("2001:db8:1:3::1"));
        assert_eq!(k("::ffff:192.0.2.1"), k("192.0.2.1"));
        assert_ne!(k("192.0.2.1"), k("192.0.2.2"));
    }
}
