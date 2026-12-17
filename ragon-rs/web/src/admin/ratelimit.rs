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

    /// Takes one token for `credential` (a key's hash or a user id) at `now` seconds; `Err(seconds)` is the
    /// wait until the next token.
    pub fn take(&mut self, credential: &str, write: bool, now: u64) -> Result<(), u64> {
        if self.buckets.len() >= MAX_BUCKETS {
            self.buckets.retain(|_, s| now.saturating_sub(s.at) < IDLE_SECONDS);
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
    fn defaults_are_the_specs_values() {
        let d = Limits::default();
        assert_eq!((d.reads.per_minute, d.reads.burst, d.writes.per_minute, d.writes.burst), (600, 100, 30, 5));
    }
}
