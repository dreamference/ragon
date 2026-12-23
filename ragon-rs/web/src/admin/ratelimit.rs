//! The per-credential rate limit of the Admin REST API (spec §Rate limits, row X13): one token
//! bucket for reads and one for writes per credential (an API key, or a person's browser session),
//! on this node. It sits in the check path both callers share, right after admission.

use std::collections::HashMap;

/// Tokens a bucket gains per minute, and the most it holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bucket {
    pub per_minute: u32,
    pub burst: u32,
}

/// The limits: the spec's proposed defaults are 600 reads a minute (burst 100) and 30 writes a minute (burst 5).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub reads: Bucket,
    pub writes: Bucket,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { reads: Bucket { per_minute: 600, burst: 100 }, writes: Bucket { per_minute: 30, burst: 5 } }
    }
}

impl Limits {
    /// The defaults, overridden by `RAGON_ADMIN_RATE_{READS,WRITES}_PER_MIN` and `RAGON_ADMIN_RATE_{READ,WRITE}_BURST`
    /// (a value that is not a positive number is ignored).
    pub fn from_env() -> Limits {
        let number = |name: &str| std::env::var(name).ok().and_then(|v| v.trim().parse::<u32>().ok()).filter(|n| *n > 0);
        let mut limits = Limits::default();
        limits.reads.per_minute = number("RAGON_ADMIN_RATE_READS_PER_MIN").unwrap_or(limits.reads.per_minute);
        limits.reads.burst = number("RAGON_ADMIN_RATE_READ_BURST").unwrap_or(limits.reads.burst);
        limits.writes.per_minute = number("RAGON_ADMIN_RATE_WRITES_PER_MIN").unwrap_or(limits.writes.per_minute);
        limits.writes.burst = number("RAGON_ADMIN_RATE_WRITE_BURST").unwrap_or(limits.writes.burst);
        limits
    }
}

struct State {
    tokens: f64,
    at: u64,
}

pub struct Limiter {
    limits: Limits,
    buckets: HashMap<(String, bool), State>,
}

/// Buckets idle this long are dropped (they have refilled long since).
const IDLE_SECONDS: u64 = 600;
const MAX_BUCKETS: usize = 1024;

impl Limiter {
    pub fn new(limits: Limits) -> Limiter {
        Limiter { limits, buckets: HashMap::new() }
    }

    pub fn set_limits(&mut self, limits: Limits) {
        self.limits = limits;
        self.buckets.clear();
    }

    /// Gives back one token of `credential` (a charge that turned out to belong to another bucket).
    pub fn refund(&mut self, credential: &str, write: bool, now: u64) {
        let bucket = if write { self.limits.writes } else { self.limits.reads };
        if let Some(state) = self.buckets.get_mut(&(credential.to_string(), write)) {
            let rate = f64::from(bucket.per_minute) / 60.0;
            let full = f64::from(bucket.burst);
            let elapsed = now.saturating_sub(state.at) as f64;
            state.tokens = (state.tokens + elapsed * rate + 1.0).min(full);
            state.at = now;
        }
    }

    /// Takes one token for `credential` (a key's hash or a user id) at `now` seconds; `Err(seconds)` is the
    /// wait until the next token.
    pub fn take(&mut self, credential: &str, write: bool, now: u64) -> Result<(), u64> {
        if self.buckets.len() >= MAX_BUCKETS {
            self.buckets.retain(|_, s| now.saturating_sub(s.at) < IDLE_SECONDS);
            // Still full of live buckets: drop the least recently used, so the map never outgrows its bound.
            while self.buckets.len() >= MAX_BUCKETS {
                let Some(oldest) = self.buckets.iter().min_by_key(|(_, s)| s.at).map(|(k, _)| k.clone()) else { break };
                self.buckets.remove(&oldest);
            }
        }
        let bucket = if write { self.limits.writes } else { self.limits.reads };
        let rate = f64::from(bucket.per_minute) / 60.0;
        let full = f64::from(bucket.burst);
        let state = self.buckets.entry((credential.to_string(), write)).or_insert(State { tokens: full, at: now });
        let elapsed = now.saturating_sub(state.at) as f64;
        state.tokens = (state.tokens + elapsed * rate).min(full);
        state.at = now;
        if state.tokens >= 1.0 {
            state.tokens -= 1.0;
            return Ok(());
        }
        Err((((1.0 - state.tokens) / rate).ceil() as u64).max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small() -> Limiter {
        Limiter::new(Limits { reads: Bucket { per_minute: 60, burst: 3 }, writes: Bucket { per_minute: 6, burst: 1 } })
    }

    #[test]
    fn a_burst_passes_then_the_next_call_waits_for_a_token() {
        let mut l = small();
        assert!((0..3).all(|_| l.take("k", false, 100).is_ok()));
        assert_eq!(l.take("k", false, 100), Err(1));
        assert!(l.take("k", false, 101).is_ok());
    }

    #[test]
    fn writes_and_reads_and_credentials_have_their_own_buckets() {
        let mut l = small();
        assert!(l.take("a", true, 0).is_ok());
        assert_eq!(l.take("a", true, 0), Err(10));
        assert!(l.take("a", false, 0).is_ok());
        assert!(l.take("b", true, 0).is_ok());
    }

    #[test]
    fn a_refund_gives_the_token_back_and_the_map_stays_bounded() {
        let mut l = small();
        assert!((0..3).all(|_| l.take("k", false, 5).is_ok()));
        l.refund("k", false, 5);
        assert!(l.take("k", false, 5).is_ok());
        for n in 0..(MAX_BUCKETS as u64 * 3) {
            let _ = l.take(&format!("c{n}"), false, 6 + n / 100);
        }
        assert!(l.buckets.len() <= MAX_BUCKETS);
    }

    #[test]
    fn defaults_are_the_specs_values() {
        let d = Limits::default();
        assert_eq!((d.reads.per_minute, d.reads.burst, d.writes.per_minute, d.writes.burst), (600, 100, 30, 5));
    }

    #[test]
    fn a_wait_counts_whole_seconds_until_the_next_token() {
        let mut l = small();
        assert!(l.take("w", true, 0).is_ok());
        assert_eq!(l.take("w", true, 4), Err(6));
        assert_eq!(l.take("w", true, 9), Err(1));
        assert!(l.take("w", true, 10).is_ok());
    }

    #[test]
    fn a_refill_never_passes_the_burst() {
        let mut l = small();
        assert!((0..3).all(|_| l.take("k", false, 0).is_ok()));
        assert!((0..3).all(|_| l.take("k", false, 10_000).is_ok()));
        assert!(l.take("k", false, 10_000).is_err());
        l.refund("k", false, 10_000);
        l.refund("k", false, 10_000);
        l.refund("k", false, 10_000);
        l.refund("k", false, 10_000);
        assert!((0..3).all(|_| l.take("k", false, 10_000).is_ok()));
        assert!(l.take("k", false, 10_000).is_err());
    }

    #[test]
    fn a_refund_for_an_unknown_credential_or_the_other_kind_changes_nothing() {
        let mut l = small();
        l.refund("ghost", true, 0);
        assert!(l.buckets.is_empty());
        assert!(l.take("k", true, 0).is_ok());
        l.refund("k", false, 0);
        assert_eq!(l.take("k", true, 0), Err(10));
    }

    #[test]
    fn new_limits_start_every_bucket_over() {
        let mut l = small();
        assert!(l.take("k", true, 0).is_ok());
        assert!(l.take("k", true, 0).is_err());
        l.set_limits(Limits { reads: Bucket { per_minute: 60, burst: 3 }, writes: Bucket { per_minute: 6, burst: 2 } });
        assert!(l.buckets.is_empty());
        assert!(l.take("k", true, 0).is_ok());
        assert!(l.take("k", true, 0).is_ok());
        assert!(l.take("k", true, 0).is_err());
    }

    #[test]
    fn a_full_map_drops_idle_buckets_first_and_keeps_the_live_ones() {
        let mut l = small();
        for n in 0..MAX_BUCKETS {
            assert!(l.take(&format!("old{n}"), false, 0).is_ok());
        }
        assert!(l.take("live", false, IDLE_SECONDS - 1).is_ok());
        assert!(l.take("late", false, IDLE_SECONDS + 5).is_ok());
        assert!(!l.buckets.contains_key(&("old0".to_string(), false)));
        assert!(l.buckets.contains_key(&("live".to_string(), false)));
        assert!(l.buckets.len() < MAX_BUCKETS);
    }
}
