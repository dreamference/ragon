//! Usage counters of the web crate (specs/DREAMFERENCE_RAGON_ADMIN_UI.md §7.4, RQ-12.1, RQ-12.2).
//!
//! The web crate is the one place that knows how many sessions each user has running. This
//! module keeps that tally and the day's peak per user, and writes a counts-only snapshot,
//! `{"day":"YYYY-MM-DD","users":[{"user":"name","sessions":N}]}`, that the primary's
//! `UsageCounters.ingest` (dreamference/accounts/usage.py) stores. Nothing else is counted here:
//! tokens are counted by the AUTH usage ledger, devices and API keys are sampled from the account
//! store. The tally takes a user name and nothing else, a name that does not match the account
//! name rule is ignored, and the snapshot has no string field but the day and the names, so no
//! text a person wrote can reach the store through it. The module has no dependency, so it
//! builds and tests on its own.

use std::collections::BTreeMap;
use std::sync::Mutex;

/// The most users a snapshot lists; the primary refuses more (`MAX_USERS` in usage.py).
pub const MAX_USERS: usize = 500;
/// The longest user name the account store accepts (`USERNAME_PATTERN` in accounts_store.py).
pub const MAX_NAME: usize = 32;

/// True when `name` matches the account store's user name rule `^[A-Za-z0-9._-]{1,32}$`.
pub fn valid_user(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
}

/// The UTC date `YYYY-MM-DD` of `unix_secs` (days-from-civil, inverted; no time zone data).
pub fn utc_day(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[derive(Default)]
struct Tally {
    day: String,
    running: BTreeMap<String, u32>,
    peak: BTreeMap<String, u32>,
}

impl Tally {
    /// Starts a new day: the peak restarts from what is running now.
    fn roll(&mut self, day: &str) {
        if self.day != day {
            self.day = day.to_string();
            self.peak = self
                .running
                .iter()
                .filter(|(_, n)| **n > 0)
                .map(|(u, n)| (u.clone(), *n))
                .collect();
        }
    }
}

/// Running sessions per user and the day's peak.
#[derive(Default)]
pub struct UsageCounters {
    tally: Mutex<Tally>,
}

impl UsageCounters {
    /// An empty tally.
    pub fn new() -> Self {
        Self::default()
    }

    /// One session of `user` started on `day` (from `utc_day`). An invalid name is ignored.
    pub fn session_started(&self, user: &str, day: &str) {
        if !valid_user(user) {
            return;
        }
        let mut t = self.tally.lock().unwrap_or_else(|e| e.into_inner());
        t.roll(day);
        if !t.running.contains_key(user) && t.running.len() >= MAX_USERS {
            return;
        }
        let now = {
            let n = t.running.entry(user.to_string()).or_insert(0);
            *n = n.saturating_add(1);
            *n
        };
        let peak = t.peak.entry(user.to_string()).or_insert(0);
        *peak = (*peak).max(now);
    }

    /// One session of `user` ended on `day`. Never goes below zero.
    pub fn session_ended(&self, user: &str, day: &str) {
        let mut t = self.tally.lock().unwrap_or_else(|e| e.into_inner());
        t.roll(day);
        if let Some(n) = t.running.get_mut(user) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                t.running.remove(user);
            }
        }
    }

    /// Sessions `user` has running now.
    pub fn running(&self, user: &str) -> u32 {
        let t = self.tally.lock().unwrap_or_else(|e| e.into_inner());
        t.running.get(user).copied().unwrap_or(0)
    }

    /// The counts-only snapshot of `day`'s peaks, as JSON for `UsageCounters.ingest`.
    pub fn snapshot_json(&self, day: &str) -> String {
        let mut t = self.tally.lock().unwrap_or_else(|e| e.into_inner());
        t.roll(day);
        // Names passed `valid_user`, so they need no escaping; the day comes from `utc_day`.
        let users: Vec<String> = t
            .peak
            .iter()
            .take(MAX_USERS)
            .map(|(user, n)| format!("{{\"user\":\"{user}\",\"sessions\":{n}}}"))
            .collect();
        format!("{{\"day\":\"{}\",\"users\":[{}]}}", t.day, users.join(","))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: &str = "2026-11-20";
    const NEXT: &str = "2026-11-21";
    const PLANTED: &str = "the secret plan for the launch party";

    #[test]
    fn utc_day_matches_known_dates() {
        assert_eq!(utc_day(0), "1970-01-01");
        assert_eq!(utc_day(951_782_400), "2000-02-29");
        assert_eq!(utc_day(1_795_176_000), "2026-11-20");
        assert_eq!(utc_day(1_795_262_399), "2026-11-21");
    }

    #[test]
    fn running_and_peak() {
        let c = UsageCounters::new();
        c.session_started("alice", DAY);
        c.session_started("alice", DAY);
        c.session_ended("alice", DAY);
        c.session_started("bob", DAY);
        assert_eq!(c.running("alice"), 1);
        assert_eq!(
            c.snapshot_json(DAY),
            r#"{"day":"2026-11-20","users":[{"user":"alice","sessions":2},{"user":"bob","sessions":1}]}"#
        );
    }

    #[test]
    fn ending_more_than_started_stays_at_zero() {
        let c = UsageCounters::new();
        c.session_ended("alice", DAY);
        c.session_started("alice", DAY);
        c.session_ended("alice", DAY);
        c.session_ended("alice", DAY);
        assert_eq!(c.running("alice"), 0);
    }

    #[test]
    fn a_new_day_restarts_the_peak_from_what_runs() {
        let c = UsageCounters::new();
        c.session_started("alice", DAY);
        c.session_started("alice", DAY);
        c.session_started("bob", DAY);
        c.session_ended("alice", DAY);
        c.session_ended("bob", DAY);
        assert_eq!(
            c.snapshot_json(NEXT),
            r#"{"day":"2026-11-21","users":[{"user":"alice","sessions":1}]}"#
        );
    }

    #[test]
    fn invalid_names_never_reach_the_snapshot() {
        let c = UsageCounters::new();
        for name in [PLANTED, "", "a\"b", "x".repeat(33).as_str(), "ünicode"] {
            c.session_started(name, DAY);
        }
        c.session_started("alice", DAY);
        let json = c.snapshot_json(DAY);
        assert!(!json.contains(PLANTED));
        assert_eq!(
            json,
            r#"{"day":"2026-11-20","users":[{"user":"alice","sessions":1}]}"#
        );
    }

    #[test]
    fn user_count_is_capped() {
        let c = UsageCounters::new();
        for i in 0..(MAX_USERS + 10) {
            c.session_started(&format!("u{i}"), DAY);
        }
        assert_eq!(c.snapshot_json(DAY).matches("\"user\"").count(), MAX_USERS);
    }

    #[test]
    fn snapshot_has_only_counted_fields() {
        let c = UsageCounters::new();
        c.session_started("alice", DAY);
        let json = c.snapshot_json(DAY);
        let keys: Vec<&str> = json.split('"').skip(1).step_by(2).collect();
        assert_eq!(
            keys,
            ["day", "2026-11-20", "users", "user", "alice", "sessions"]
        );
    }
}
