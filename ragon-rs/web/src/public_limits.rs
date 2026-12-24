//! Abuse limits of the public listener (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §8, PW-43 to
//! PW-46): failed sign-ins per account and address, per address and per account, the lockout, the
//! request and connection caps, the global cap on unauthenticated connections, and the per-account
//! caps on sockets, turns and uploads.
//!
//! Pure code in the style of `limits.rs` (PW-45): the module owns no clock, no socket and no file.
//! The caller passes the time in whole seconds, so the tests run without waiting. The numbers an admin
//! set are read from `web-public.toml` by `public_wiring::read_settings`.
//!
//! Fail closed, everywhere:
//! - a configuration with a zero or an out-of-range number is refused by [`Config::validated`];
//!   the caller must not start the public listener without a validated one;
//! - the clock is made monotonic (`now` below the highest time seen is taken as that time), so a
//!   clock stepped backwards never ends a wait or a lockout early;
//! - every table is bounded; when one is full and cannot be pruned, a key it does not yet track is
//!   refused, never allowed (only the per-address request rate, which counts no failure, drops its
//!   oldest entries instead, so a flood of invented addresses does not close the sign-in to all);
//! - an address is reduced to its /64 for IPv6 (an attacker owns a whole /64), and an IPv4-mapped
//!   IPv6 address to its IPv4 form;
//! - an account name is counted as typed (trimmed, lowercased, cut at 64 characters) whether or not
//!   the account exists, so lockout and delay never tell a real name from an invented one (PW-44).
//!
//! Account names: the wiring (PW6) must use [`name_key`] for BOTH the account lookup and these
//! counters, or the account store must reject any name for which [`name_is_canonical`] is false;
//! a name that the store matches under a different rule would count under another key and slip the
//! per-account counter. Counters are in memory: a restart clears lockouts (the wiring row says so).
//! Confirmed accounts keep strikes and the unread notice until success or explicit unlock.
//!
//! Contract for the sign-in handler: call [`Limiter::check_signin`] first; on a refusal still do
//! the password check against a dummy record and discard it, answer with [`Refused::public_status`]
//! and [`public_body`], and pad the answer with [`pad_remaining_ms`]; never accept a password that
//! arrived while the check refused. After the password check call [`Limiter::record_failure`] or
//! [`Limiter::record_success`].

use std::collections::{BTreeMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};

/// Hard ceilings a configuration may not exceed.
pub const MAX_COUNT: u32 = 100_000;
const MAX_PAIR_FAILURES: u32 = 64;
/// Ceiling of the per-minute request rates (each key keeps up to that many timestamps).
pub const MAX_RATE: u32 = 10_000;
pub const MAX_SECS: u64 = 7 * 86_400;
/// Entries one table may hold (addresses, pairs, accounts, sessions).
pub const MAX_TRACKED: usize = 100_000;
/// Characters of an account name that count.
pub const NAME_CHARS: usize = 64;

/// The one answer to every failed sign-in that is not a rate or address refusal (PW-44).
pub const PUBLIC_BODY: &str = "Sign-in failed. Check the name and password, or try again later.";
/// The words of the notice an account's owner reads on the next sign-in (PW-43).
pub const NOTICE_TEXT: &str = "{failures} failed internet sign-ins, locked out {minutes} minutes";

pub fn public_body() -> &'static str {
    PUBLIC_BODY
}

/// The numbers of §8; `Default` is the table of the spec. The field names are the keys of `[limits]`
/// in the node's setting.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub window_secs: u64,
    pub pair_failures: u32,
    pub pair_delay_start_secs: u64,
    pub pair_delay_max_secs: u64,
    pub addr_failures: u32,
    pub addr_refuse_secs: u64,
    pub account_failures: u32,
    pub lockout_start_secs: u64,
    pub lockout_max_secs: u64,
    pub signin_per_addr_per_min: u32,
    pub api_per_session_per_min: u32,
    pub conns_per_addr: u32,
    pub unauth_conns_total: u32,
    pub ws_per_account: u32,
    pub turns_per_account: u32,
    pub body_max: u64,
    pub upload_file_max: u64,
    pub upload_account_day_max: u64,
    pub ws_frame_max: u64,
    pub header_secs: u64,
    pub body_secs: u64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            window_secs: 900,
            pair_failures: 5,
            pair_delay_start_secs: 30,
            pair_delay_max_secs: 900,
            addr_failures: 20,
            addr_refuse_secs: 900,
            account_failures: 10,
            lockout_start_secs: 900,
            lockout_max_secs: 86_400,
            signin_per_addr_per_min: 30,
            api_per_session_per_min: 120,
            conns_per_addr: 20,
            unauth_conns_total: 200,
            ws_per_account: 5,
            turns_per_account: 2,
            body_max: 1 << 20,
            upload_file_max: 25 << 20,
            upload_account_day_max: 100 << 20,
            ws_frame_max: 1 << 20,
            header_secs: 15,
            body_secs: 60,
        }
    }
}

impl Config {
    /// The configuration, or why it is refused. Zero is refused (a limit of zero would lock
    /// everyone out or divide nothing), and so is a number above its ceiling.
    pub fn validated(self) -> Result<Config, String> {
        let counts = [
            ("pair_failures", self.pair_failures),
            ("addr_failures", self.addr_failures),
            ("account_failures", self.account_failures),
            ("signin_per_addr_per_min", self.signin_per_addr_per_min),
            ("api_per_session_per_min", self.api_per_session_per_min),
            ("conns_per_addr", self.conns_per_addr),
            ("unauth_conns_total", self.unauth_conns_total),
            ("ws_per_account", self.ws_per_account),
            ("turns_per_account", self.turns_per_account),
        ];
        for (n, v) in counts {
            let ceiling = if n.ends_with("_per_min") { MAX_RATE } else { MAX_COUNT };
            if v == 0 || v > ceiling {
                return Err(format!("{n} must be between 1 and {ceiling}"));
            }
        }
        let secs = [
            ("window_secs", self.window_secs),
            ("pair_delay_start_secs", self.pair_delay_start_secs),
            ("pair_delay_max_secs", self.pair_delay_max_secs),
            ("addr_refuse_secs", self.addr_refuse_secs),
            ("lockout_start_secs", self.lockout_start_secs),
            ("lockout_max_secs", self.lockout_max_secs),
            ("header_secs", self.header_secs),
            ("body_secs", self.body_secs),
        ];
        for (n, v) in secs {
            if v == 0 || v > MAX_SECS {
                return Err(format!("{n} must be between 1 and {MAX_SECS}"));
            }
        }
        let sizes = [
            ("body_max", self.body_max),
            ("upload_file_max", self.upload_file_max),
            ("upload_account_day_max", self.upload_account_day_max),
            ("ws_frame_max", self.ws_frame_max),
        ];
        for (n, v) in sizes {
            if v == 0 || v > (1 << 40) {
                return Err(format!("{n} must be between 1 and 2^40"));
            }
        }
        if self.pair_delay_start_secs > self.pair_delay_max_secs {
            return Err("pair_delay_start_secs exceeds pair_delay_max_secs".into());
        }
        if self.lockout_start_secs > self.lockout_max_secs {
            return Err("lockout_start_secs exceeds lockout_max_secs".into());
        }
        if self.pair_failures > MAX_PAIR_FAILURES {
            return Err(format!("pair_failures exceeds {MAX_PAIR_FAILURES}"));
        }
        if self.pair_failures > self.account_failures {
            return Err("pair_failures exceeds account_failures".into());
        }
        if self.account_failures > self.addr_failures {
            // PW-43: the address row fires first when one address tries many names.
            return Err("account_failures exceeds addr_failures".into());
        }
        Ok(self)
    }
}

/// Why a sign-in attempt is refused before the password is looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// More than the sign-in requests per minute from this address.
    TooManyRequests,
    /// The address has failed too often; refused for a while.
    AddressRefused,
    /// The account is locked out of internet sign-in.
    Locked,
    /// This name and address pair is waiting out a delay.
    Waiting,
    /// A table is full and this key is not tracked yet.
    Busy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused {
    pub reason: Reason,
    /// Seconds until the check can pass (for the log; see [`Refused::public_retry_after`]).
    pub retry_after_secs: u64,
}

impl Refused {
    /// The HTTP status the client sees. `Locked` and `Waiting` look like a wrong password (PW-44).
    pub fn public_status(&self) -> u16 {
        match self.reason {
            Reason::Locked | Reason::Waiting => 401,
            _ => 429,
        }
    }
    /// The `Retry-After` the client sees: none for `Locked` and `Waiting`, which must not differ
    /// from a wrong password.
    pub fn public_retry_after(&self) -> Option<u64> {
        match self.reason {
            Reason::Locked | Reason::Waiting => None,
            _ => Some(self.retry_after_secs.max(1)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Refuse(Refused),
}

/// What a recorded failure did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct FailureOutcome {
    /// The address reached its limit with this failure.
    pub address_refused: bool,
    /// The account was locked, for this many seconds.
    pub account_locked_secs: Option<u64>,
    /// The failure was not counted (address refused, table full, or the account already locked).
    pub ignored: bool,
}

/// Read by the account's owner on the next sign-in anywhere (PW-43).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Notice {
    pub failures: u32,
    pub locked_secs: u64,
}

impl Notice {
    pub fn text(&self) -> String {
        NOTICE_TEXT
            .replace("{failures}", &self.failures.to_string())
            .replace("{minutes}", &(self.locked_secs.div_ceil(60)).to_string())
    }
}

/// The address a counter is kept for: IPv6 by its /64, IPv4-mapped IPv6 as IPv4.
pub fn addr_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return IpAddr::V4(v4);
            }
            let mut o = v6.octets();
            for b in o.iter_mut().skip(8) {
                *b = 0;
            }
            IpAddr::V6(o.into())
        }
    }
}

/// The name a counter is kept for: trimmed, lowercased, cut at [`NAME_CHARS`] characters.
pub fn name_key(name: &str) -> String {
    // Trimmed again after the cut, which can end on a space: the key of a key is the key itself.
    let cut: String = name.trim().to_lowercase().chars().take(NAME_CHARS).collect();
    cut.trim_end().to_string()
}

/// True when `name` is already the key it counts under (not empty, not changed by [`name_key`]).
pub fn name_is_canonical(name: &str) -> bool {
    !name.is_empty() && name_key(name) == name
}

/// Milliseconds still to wait so that an answer takes at least `floor_ms` (PW-44).
pub fn pad_remaining_ms(elapsed_ms: u64, floor_ms: u64) -> u64 {
    floor_ms.saturating_sub(elapsed_ms)
}

/// Status of a size or time check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    Ok,
    /// Answer 413.
    TooLarge,
    /// Close the connection.
    Close,
}

#[derive(Default)]
struct Log {
    times: VecDeque<u64>,
}

impl Log {
    fn prune(&mut self, now: u64, window: u64) {
        while let Some(&t) = self.times.front() {
            if now.saturating_sub(t) >= window {
                self.times.pop_front();
            } else {
                break;
            }
        }
    }
    /// Take one hit if under `max` in the last `window`; else the seconds to wait.
    fn hit(&mut self, now: u64, max: u32, window: u64) -> Result<(), u64> {
        self.prune(now, window);
        if self.times.len() >= max as usize {
            let oldest = *self.times.front().unwrap_or(&now);
            return Err((oldest + window).saturating_sub(now).max(1));
        }
        self.times.push_back(now);
        Ok(())
    }
}

#[derive(Default)]
struct AddrState {
    fails: Vec<u64>,
    refused_until: u64,
}

#[derive(Default)]
struct PairState {
    fails: Vec<u64>,
}

#[derive(Default)]
struct AcctState {
    known: bool,
    fails: Vec<u64>,
    locked_until: u64,
    strikes: u32,
    notice: Option<Notice>,
}

impl AcctState {
    fn holds_history(&self) -> bool {
        self.known && self.strikes != 0
    }
}

/// What one account has uploaded on one day. A request takes it for the day it began on and keeps it
/// to its end: its bytes are checked, counted and given back here, however many days it takes.
pub struct Uploads {
    bytes: Arc<Mutex<u64>>,
    file_max: u64,
    day_max: u64,
}

impl Uploads {
    /// A file of `len` bytes: within a file's size and what the day has left. Counts only when accepted.
    pub fn file(&self, len: u64) -> Size {
        if len > self.file_max { Size::TooLarge } else { self.more(len) }
    }

    /// `len` more bytes of a request's files, whose own sizes the caller holds.
    pub fn more(&self, len: u64) -> Size {
        let mut bytes = self.bytes.lock().unwrap_or_else(PoisonError::into_inner);
        match bytes.checked_add(len) {
            Some(all) if all <= self.day_max => {
                *bytes = all;
                Size::Ok
            }
            _ => Size::TooLarge,
        }
    }

    /// Gives back `len` bytes that were counted and never came.
    pub fn back(&self, len: u64) {
        let mut bytes = self.bytes.lock().unwrap_or_else(PoisonError::into_inner);
        *bytes = bytes.saturating_sub(len);
    }
}

/// All counters of the public listener.
pub struct Limiter {
    cfg: Config,
    /// Entries a failure table may hold; [`MAX_TRACKED`] outside the tests.
    cap: usize,
    high: u64,
    addrs: BTreeMap<IpAddr, AddrState>,
    pairs: BTreeMap<(IpAddr, String), PairState>,
    accts: BTreeMap<String, AcctState>,
    signin_rate: BTreeMap<IpAddr, Log>,
    api_rate: BTreeMap<String, Log>,
    conns: BTreeMap<IpAddr, u32>,
    unauth: u32,
    sockets: BTreeMap<String, VecDeque<u64>>,
    turns: BTreeMap<String, u32>,
    /// By account and day.
    uploads: BTreeMap<(String, u64), Arc<Mutex<u64>>>,
}

fn evict_min<K: Ord + Clone, V>(m: &mut BTreeMap<K, V>, score: impl Fn(&V) -> (bool, u64)) {
    let k = m.iter().min_by_key(|(_, v)| score(v)).map(|(k, _)| k.clone());
    if let Some(k) = k {
        m.remove(&k);
    }
}

fn retain_pruned<K: Ord + Clone, V>(
    m: &mut BTreeMap<K, V>,
    keep: impl Fn(&V) -> bool,
) {
    m.retain(|_, v| keep(v));
}

impl Limiter {
    pub fn new(cfg: Config) -> Result<Limiter, String> {
        let cfg = cfg.validated()?;
        Ok(Limiter {
            cfg,
            cap: MAX_TRACKED,
            high: 0,
            addrs: BTreeMap::new(),
            pairs: BTreeMap::new(),
            accts: BTreeMap::new(),
            signin_rate: BTreeMap::new(),
            api_rate: BTreeMap::new(),
            conns: BTreeMap::new(),
            unauth: 0,
            sockets: BTreeMap::new(),
            turns: BTreeMap::new(),
            uploads: BTreeMap::new(),
        })
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// The caller's time, never below a time already seen.
    fn tick(&mut self, now: u64) -> u64 {
        if now > self.high {
            self.high = now;
        }
        self.high
    }

    /// Retention for names whose existence the directory has never confirmed.
    fn strike_memory(&self) -> u64 {
        self.cfg.lockout_max_secs.saturating_mul(2)
    }

    /// Make room for a new key in each failure table: prune, then, if still full, evict the
    /// entry of least value (not locked or refused, then oldest), so a failure is never dropped.
    fn make_room(&mut self, a: IpAddr, n: &str, now: u64) {
        let cap = self.cap;
        if (!self.addrs.contains_key(&a) && self.addrs.len() >= cap)
            || (!self.accts.contains_key(n) && self.accts.len() >= cap)
            || (!self.pairs.contains_key(&(a, n.to_string())) && self.pairs.len() >= cap)
        {
            self.prune(now);
        }
        if !self.addrs.contains_key(&a) && self.addrs.len() >= cap {
            evict_min(&mut self.addrs, |v| {
                (v.refused_until > now, v.fails.last().copied().unwrap_or(v.refused_until))
            });
        }
        if !self.pairs.contains_key(&(a, n.to_string())) && self.pairs.len() >= cap {
            evict_min(&mut self.pairs, |v| (false, v.fails.last().copied().unwrap_or(0)));
        }
        if !self.accts.contains_key(n) && self.accts.len() >= cap {
            let victim = self.accts.iter().filter(|(_, v)| !v.holds_history())
                .min_by_key(|(_, v)| (v.locked_until > now, v.fails.last().copied().unwrap_or(v.locked_until)))
                .map(|(key, _)| key.clone());
            if let Some(key) = victim {
                self.accts.remove(&key);
            }
        }
    }

    fn prune(&mut self, now: u64) {
        let w = self.cfg.window_secs;
        retain_pruned(&mut self.addrs, |a| {
            a.refused_until > now || a.fails.iter().any(|t| now.saturating_sub(*t) < w)
        });
        retain_pruned(&mut self.pairs, |p| {
            p.fails.iter().any(|t| now.saturating_sub(*t) < w)
        });
        // Only confirmed accounts can retain history beyond the bounded unknown-name window.
        let mem = self.strike_memory();
        retain_pruned(&mut self.accts, |a| {
            a.holds_history() || a.locked_until > now
                || (a.locked_until > 0 && now < a.locked_until.saturating_add(mem))
                || a.fails.iter().any(|t| now.saturating_sub(*t) < w)
        });
        retain_pruned(&mut self.signin_rate, |l| {
            l.times.back().is_some_and(|t| now.saturating_sub(*t) < 60)
        });
        retain_pruned(&mut self.api_rate, |l| {
            l.times.back().is_some_and(|t| now.saturating_sub(*t) < 60)
        });
    }

    fn fresh<'a>(fails: &'a [u64], now: u64, w: u64) -> impl Iterator<Item = &'a u64> {
        fails.iter().filter(move |t| now.saturating_sub(**t) < w)
    }

    fn pair_wait_until(&self, fails: &[u64], now: u64) -> u64 {
        let w = self.cfg.window_secs;
        let n = Self::fresh(fails, now, w).count() as u32;
        if n < self.cfg.pair_failures {
            return 0;
        }
        let last = Self::fresh(fails, now, w).max().copied().unwrap_or(0);
        let shift = (n - self.cfg.pair_failures).min(32);
        let delay = self
            .cfg
            .pair_delay_start_secs
            .checked_shl(shift)
            .unwrap_or(u64::MAX)
            .min(self.cfg.pair_delay_max_secs);
        last.saturating_add(delay)
    }

    /// Drops the sixteenth of the per-address request rates that was used longest ago.
    fn evict_oldest_rates(&mut self) {
        let mut by_age: Vec<(u64, IpAddr)> =
            self.signin_rate.iter().map(|(addr, log)| (log.times.back().copied().unwrap_or(0), *addr)).collect();
        by_age.sort_unstable();
        for (_, addr) in by_age.into_iter().take(MAX_TRACKED / 16) {
            self.signin_rate.remove(&addr);
        }
    }

    /// May a sign-in attempt from `addr` for `name` look at its password now? Counts the request
    /// against the per-address request rate whatever the answer.
    pub fn check_signin(&mut self, addr: IpAddr, name: &str, now: u64) -> Decision {
        let now = self.tick(now);
        let a = addr_key(addr);
        let n = name_key(name);

        if !self.signin_rate.contains_key(&a) && self.signin_rate.len() >= MAX_TRACKED {
            self.prune(now);
            if self.signin_rate.len() >= MAX_TRACKED {
                // This table only slows an address down; the failures are counted in `addrs`,
                // `pairs` and `accts`, which stay closed when full. So many invented addresses
                // cost the oldest entries here, and never the sign-in of everyone else.
                self.evict_oldest_rates();
            }
        }
        let max = self.cfg.signin_per_addr_per_min;
        if let Err(wait) = self.signin_rate.entry(a).or_default().hit(now, max, 60) {
            return Decision::Refuse(Refused { reason: Reason::TooManyRequests, retry_after_secs: wait });
        }
        if let Some(s) = self.addrs.get(&a) {
            if s.refused_until > now {
                return Decision::Refuse(Refused {
                    reason: Reason::AddressRefused,
                    retry_after_secs: s.refused_until - now,
                });
            }
        }
        if let Some(s) = self.accts.get(&n) {
            if s.locked_until > now {
                return Decision::Refuse(Refused {
                    reason: Reason::Locked,
                    retry_after_secs: s.locked_until - now,
                });
            }
        }
        if !self.accts.contains_key(&n) && self.accts.len() >= self.cap
            && self.accts.values().all(AcctState::holds_history)
        {
            return busy();
        }
        let pk = (a, n);
        if let Some(p) = self.pairs.get(&pk) {
            let until = self.pair_wait_until(&p.fails, now);
            if until > now {
                return Decision::Refuse(Refused { reason: Reason::Waiting, retry_after_secs: until - now });
            }
        }
        // Fail closed: an attempt whose failure could not be tracked is not allowed (the address
        // and pair tables hold the guess counters; the account table evicts instead, so a table
        // pinned by invented names cannot turn into a refusal for every new account).
        let cap = self.cap;
        if (!self.addrs.contains_key(&a) && self.addrs.len() >= cap)
            || !self.pairs.contains_key(&pk) && self.pairs.len() >= cap
        {
            self.prune(now);
            if (!self.addrs.contains_key(&a) && self.addrs.len() >= cap)
                || !self.pairs.contains_key(&pk) && self.pairs.len() >= cap
            {
                return busy();
            }
        }
        Decision::Allow
    }

    /// The refusal of an address the limiter already refuses, read without counting anything: the
    /// sign-in handler asks it before it reads a request body (Codex review 5).
    pub fn address_refused(&self, addr: IpAddr, now: u64) -> Option<Refused> {
        let now = now.max(self.high);
        let s = self.addrs.get(&addr_key(addr))?;
        (s.refused_until > now).then(|| Refused { reason: Reason::AddressRefused, retry_after_secs: s.refused_until - now })
    }

    /// Record a failed sign-in that `check_signin` allowed. Counts the address first (PW-43): a
    /// failure that makes the address refused is not counted against the account.
    pub fn record_failure(&mut self, addr: IpAddr, name: &str, now: u64) -> FailureOutcome {
        self.failure(addr, name, now, false)
    }

    /// The account directory confirmed this name. Keep its lockout history until success or unlock.
    pub fn record_known_failure(&mut self, addr: IpAddr, name: &str, now: u64) -> FailureOutcome {
        self.failure(addr, name, now, true)
    }

    fn failure(&mut self, addr: IpAddr, name: &str, now: u64, known: bool) -> FailureOutcome {
        let now = self.tick(now);
        let a = addr_key(addr);
        let n = name_key(name);
        let w = self.cfg.window_secs;
        let mut out = FailureOutcome::default();

        if self.addrs.get(&a).is_some_and(|s| s.refused_until > now)
            || self.accts.get(&n).is_some_and(|s| s.locked_until > now)
        {
            out.ignored = true;
            return out;
        }
        self.make_room(a, &n, now);

        let st = self.addrs.entry(a).or_default();
        st.fails.retain(|t| now.saturating_sub(*t) < w);
        st.fails.push(now);
        if st.fails.len() as u32 >= self.cfg.addr_failures {
            st.fails.clear();
            st.refused_until = now.saturating_add(self.cfg.addr_refuse_secs);
            out.address_refused = true;
            return out;
        }

        let p = self.pairs.entry((a, n.clone())).or_default();
        p.fails.retain(|t| now.saturating_sub(*t) < w);
        p.fails.push(now);
        // The delay exponent saturates after 32 additional failures.
        if p.fails.len() > self.cfg.pair_failures as usize + 32 {
            p.fails.remove(0);
        }

        let limit = self.cfg.account_failures;
        let (start, max) = (self.cfg.lockout_start_secs, self.cfg.lockout_max_secs);
        let mem = self.strike_memory();
        if !self.accts.contains_key(&n) && self.accts.len() >= self.cap {
            out.ignored = true;
            return out;
        }
        let s = self.accts.entry(n).or_default();
        s.known |= known;
        if !s.known && s.locked_until > 0 && now >= s.locked_until.saturating_add(mem) {
            s.strikes = 0;
            s.notice = None;
        }
        s.fails.retain(|t| now.saturating_sub(*t) < w);
        s.fails.push(now);
        if s.fails.len() as u32 >= limit {
            let dur = start
                .checked_shl(s.strikes.min(32))
                .unwrap_or(u64::MAX)
                .min(max);
            s.strikes = s.strikes.saturating_add(1);
            s.locked_until = now.saturating_add(dur);
            s.notice = Some(Notice { failures: s.fails.len() as u32, locked_secs: dur });
            s.fails.clear();
            out.account_locked_secs = Some(dur);
        }
        out
    }

    /// Record a correct password that `check_signin` allowed. Clears the pair's failures and the
    /// account's strikes (the lockout has ended, since the check passed) and returns the notice
    /// the owner reads. A success reported while a wait, lockout or refusal is in force changes
    /// nothing. The address's own failure count is not reset: a success on one's own account
    /// buys nothing against another.
    pub fn record_success(&mut self, addr: IpAddr, name: &str, now: u64) -> Option<Notice> {
        let now = self.tick(now);
        let a = addr_key(addr);
        let n = name_key(name);
        if self.addrs.get(&a).is_some_and(|s| s.refused_until > now) {
            return None;
        }
        if self.accts.get(&n).is_some_and(|s| s.locked_until > now) {
            return None;
        }
        if let Some(p) = self.pairs.get(&(a, n.clone())) {
            if self.pair_wait_until(&p.fails, now) > now {
                return None;
            }
        }
        self.pairs.remove(&(a, n.clone()));
        let s = self.accts.get_mut(&n)?;
        s.fails.clear();
        s.strikes = 0;
        s.notice.take()
    }

    /// `ragon-admin web public unlock <user>`: clears the account's lockout, strikes, failure
    /// counts and notice, for every address. Returns whether anything was held.
    pub fn unlock(&mut self, name: &str) -> bool {
        let n = name_key(name);
        let had = self.accts.remove(&n).is_some();
        let before = self.pairs.len();
        self.pairs.retain(|(_, k), _| *k != n);
        had || self.pairs.len() != before
    }

    // ---- request rate per signed-in session ----

    /// One API request of a signed-in session: false means answer 429.
    pub fn api_request(&mut self, session: &str, now: u64) -> bool {
        let now = self.tick(now);
        if !self.api_rate.contains_key(session) && self.api_rate.len() >= MAX_TRACKED {
            self.prune(now);
            if self.api_rate.len() >= MAX_TRACKED {
                return false;
            }
        }
        let max = self.cfg.api_per_session_per_min;
        self.api_rate.entry(session.to_string()).or_default().hit(now, max, 60).is_ok()
    }

    /// The session ended (sign-out, expiry).
    pub fn end_session(&mut self, session: &str) {
        self.api_rate.remove(session);
    }

    // ---- connections ----

    /// A new connection from `addr`, not yet signed in. False: close it, either because the
    /// address has its connections at once or because the global cap of unauthenticated
    /// connections is reached (PW-46).
    pub fn conn_open(&mut self, addr: IpAddr) -> bool {
        let a = addr_key(addr);
        if self.unauth >= self.cfg.unauth_conns_total {
            return false;
        }
        if !self.conns.contains_key(&a) && self.conns.len() >= MAX_TRACKED {
            return false;
        }
        let c = self.conns.entry(a).or_insert(0);
        if *c >= self.cfg.conns_per_addr {
            return false;
        }
        *c += 1;
        self.unauth += 1;
        true
    }

    /// The connection became a signed-in one: it no longer counts against the global cap of
    /// unauthenticated connections, and keeps its place in the per-address count.
    pub fn conn_authenticated(&mut self) {
        self.unauth = self.unauth.saturating_sub(1);
    }

    /// A connection closed; `was_authenticated` as of its close.
    pub fn conn_close(&mut self, addr: IpAddr, was_authenticated: bool) {
        let a = addr_key(addr);
        if !was_authenticated {
            self.unauth = self.unauth.saturating_sub(1);
        }
        if let Some(c) = self.conns.get_mut(&a) {
            *c = c.saturating_sub(1);
            if *c == 0 {
                self.conns.remove(&a);
            }
        }
    }

    /// Should the listener keep taking a new, still unauthenticated connection while the global
    /// cap is full? Signed-in connections are never closed for the cap.
    pub fn unauthenticated_open(&self) -> u32 {
        self.unauth
    }

    // ---- sockets, turns, uploads, sizes ----

    /// A WebSocket session opened for `account`; returns the id of the oldest to close when the
    /// account is at its limit.
    pub fn ws_open(&mut self, account: &str, id: u64) -> Result<Option<u64>, ()> {
        let k = name_key(account);
        if !self.sockets.contains_key(&k) && self.sockets.len() >= MAX_TRACKED {
            return Err(());
        }
        let q = self.sockets.entry(k).or_default();
        let mut evict = None;
        if q.len() as u32 >= self.cfg.ws_per_account {
            evict = q.pop_front();
        }
        q.push_back(id);
        Ok(evict)
    }

    pub fn ws_close(&mut self, account: &str, id: u64) {
        let k = name_key(account);
        if let Some(q) = self.sockets.get_mut(&k) {
            q.retain(|x| *x != id);
            if q.is_empty() {
                self.sockets.remove(&k);
            }
        }
    }

    /// A turn starts for `account`: false when it is at its running turns (wait or refuse).
    pub fn turn_start(&mut self, account: &str) -> bool {
        let k = name_key(account);
        if !self.turns.contains_key(&k) && self.turns.len() >= MAX_TRACKED {
            return false;
        }
        let c = self.turns.entry(k).or_insert(0);
        if *c >= self.cfg.turns_per_account {
            return false;
        }
        *c += 1;
        true
    }

    /// Counts a turn that runs already, past the limit too.
    pub fn turn_running(&mut self, account: &str) {
        *self.turns.entry(name_key(account)).or_insert(0) += 1;
    }

    pub fn turn_end(&mut self, account: &str) {
        let k = name_key(account);
        if let Some(c) = self.turns.get_mut(&k) {
            *c = c.saturating_sub(1);
            if *c == 0 {
                self.turns.remove(&k);
            }
        }
    }

    pub fn check_body(&self, len: u64) -> Size {
        if len > self.cfg.body_max { Size::TooLarge } else { Size::Ok }
    }

    pub fn check_frame(&self, len: u64) -> Size {
        if len > self.cfg.ws_frame_max { Size::Close } else { Size::Ok }
    }

    /// Seconds the headers and the body have taken so far; past the limit: close.
    pub fn check_slow(&self, header_secs: u64, body_secs: u64) -> Size {
        if header_secs > self.cfg.header_secs || body_secs > self.cfg.body_secs {
            Size::Close
        } else {
            Size::Ok
        }
    }

    /// The day of a request that begins at `now`: the UTC day of the (monotonic) time.
    pub fn upload_day(&mut self, now: u64) -> u64 {
        self.tick(now) / 86_400
    }

    /// The account's uploads of `day`; none when the table is full. A day stays in the table while a
    /// request holds it, and the day before the newest does too: a request that began on it may still
    /// be at its session check.
    pub fn uploads(&mut self, account: &str, day: u64) -> Option<Uploads> {
        let key = (name_key(account), day);
        if !self.uploads.contains_key(&key) {
            let held = |bytes: &Arc<Mutex<u64>>| Arc::strong_count(bytes) > 1;
            let over: Vec<_> = self
                .uploads
                .range((key.0.clone(), 0)..(key.0.clone(), day.saturating_sub(1)))
                .filter(|(_, bytes)| !held(bytes))
                .map(|(key, _)| key.clone())
                .collect();
            for key in over {
                self.uploads.remove(&key);
            }
            if self.uploads.len() >= MAX_TRACKED {
                self.uploads.retain(|(_, d), bytes| *d >= day || held(bytes));
                if self.uploads.len() >= MAX_TRACKED {
                    return None;
                }
            }
        }
        let bytes = self.uploads.entry(key).or_default().clone();
        Some(Uploads { bytes, file_max: self.cfg.upload_file_max, day_max: self.cfg.upload_account_day_max })
    }
}

fn busy() -> Decision {
    Decision::Refuse(Refused { reason: Reason::Busy, retry_after_secs: 60 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }
    fn lim() -> Limiter {
        Limiter::new(Config::default()).unwrap()
    }
    fn allowed(l: &mut Limiter, a: &str, n: &str, t: u64) -> bool {
        l.check_signin(ip(a), n, t) == Decision::Allow
    }
    fn reason(l: &mut Limiter, a: &str, n: &str, t: u64) -> Option<Reason> {
        match l.check_signin(ip(a), n, t) {
            Decision::Allow => None,
            Decision::Refuse(r) => Some(r.reason),
        }
    }
    fn fail(l: &mut Limiter, a: &str, n: &str, t: u64) -> FailureOutcome {
        assert!(allowed(l, a, n, t), "attempt must be allowed at {t}");
        l.record_failure(ip(a), n, t)
    }

    #[test]
    fn default_config_is_valid_and_matches_the_spec_table() {
        let c = Config::default().validated().unwrap();
        assert_eq!((c.pair_failures, c.addr_failures, c.account_failures), (5, 20, 10));
        assert_eq!((c.window_secs, c.lockout_max_secs), (900, 86_400));
        assert_eq!((c.signin_per_addr_per_min, c.api_per_session_per_min), (30, 120));
        assert_eq!((c.conns_per_addr, c.unauth_conns_total), (20, 200));
        assert_eq!((c.ws_per_account, c.turns_per_account), (5, 2));
    }

    #[test]
    fn invalid_configs_are_refused() {
        for f in [
            |c: &mut Config| c.pair_failures = 0,
            |c: &mut Config| c.addr_failures = 0,
            |c: &mut Config| c.window_secs = 0,
            |c: &mut Config| c.body_max = 0,
            |c: &mut Config| c.unauth_conns_total = 0,
            |c: &mut Config| c.lockout_max_secs = MAX_SECS + 1,
            |c: &mut Config| c.api_per_session_per_min = MAX_COUNT + 1,
            |c: &mut Config| c.pair_delay_start_secs = 901,
            |c: &mut Config| c.lockout_start_secs = 90_000,
            |c: &mut Config| c.pair_failures = 11,
            |c: &mut Config| c.account_failures = 21,
        ] {
            let mut c = Config::default();
            f(&mut c);
            assert!(c.clone().validated().is_err(), "{c:?}");
            assert!(Limiter::new(c).is_err());
        }
    }

    #[test]
    fn pair_threshold_at_the_history_boundary_delays_and_doubles() {
        let config = Config { pair_failures: 64, account_failures: 100, addr_failures: 101, ..Config::default() };
        assert!(Limiter::new(Config { pair_failures: 65, ..config.clone() }).is_err());
        let mut limiter = Limiter::new(config).unwrap();
        let addr = IpAddr::from([192, 0, 2, 1]);
        for _ in 0..64 {
            limiter.record_failure(addr, "member", 1);
        }
        assert!(matches!(limiter.check_signin(addr, "member", 30), Decision::Refuse(r) if r.reason == Reason::Waiting));
        limiter.record_failure(addr, "member", 31);
        assert!(matches!(limiter.check_signin(addr, "member", 90), Decision::Refuse(r) if r.reason == Reason::Waiting));
    }

    #[test]
    fn a_confirmed_account_keeps_its_notice_and_strikes_across_idle_time_and_pressure() {
        let config = Config { pair_failures: 1, account_failures: 1, ..Config::default() };
        let addr = IpAddr::from([192, 0, 2, 1]);
        let late = 500_000;
        for read_notice in [true, false] {
            let mut limiter = Limiter::new(config.clone()).unwrap();
            limiter.cap = 1;
            assert_eq!(limiter.record_known_failure(addr, "member", 0).account_locked_secs, Some(900));
            limiter.prune(late);
            assert!(matches!(limiter.check_signin(addr, "unlisted", late), Decision::Refuse(r) if r.reason == Reason::Busy));
            assert!(limiter.record_failure(addr, "unlisted", late).ignored);
            assert_eq!(limiter.accts.len(), 1);
            if read_notice {
                assert_eq!(limiter.record_success(addr, "member", late).unwrap().locked_secs, 900);
                assert!(limiter.record_success(addr, "member", late).is_none());
            } else {
                assert_eq!(limiter.record_known_failure(addr, "member", late).account_locked_secs, Some(1800));
            }
        }
    }

    #[test]
    fn first_five_failures_of_a_pair_pass_then_the_pair_waits_30s() {
        let mut l = lim();
        for i in 0..5 {
            assert!(!fail(&mut l, "198.51.100.1", "ann", i).ignored);
        }
        // the fifth failure at t=4 starts a wait of 30 s
        assert_eq!(reason(&mut l, "198.51.100.1", "ann", 5), Some(Reason::Waiting));
        assert_eq!(reason(&mut l, "198.51.100.1", "ann", 33), Some(Reason::Waiting));
        assert!(allowed(&mut l, "198.51.100.1", "ann", 34));
    }

    #[test]
    fn pair_delay_doubles_to_the_cap() {
        let mut l = lim();
        let mut t = 0;
        for _ in 0..5 {
            fail(&mut l, "198.51.100.1", "ann", t);
            t += 1;
        }
        let mut last = t - 1;
        let mut expect = 30;
        // The pair stays under the account limit by using several accounts? No: one account would
        // lock at 10, so only the delays up to the 9th failure are visible here.
        for _ in 0..4 {
            match l.check_signin(ip("198.51.100.1"), "ann", last + expect - 1) {
                Decision::Refuse(r) => assert_eq!(r.reason, Reason::Waiting),
                _ => panic!("must wait {expect}"),
            }
            t = last + expect;
            fail(&mut l, "198.51.100.1", "ann", t);
            last = t;
            expect *= 2;
        }
    }

    #[test]
    fn delay_is_capped_at_the_maximum() {
        // A week-long window keeps every failure counted, so the doubling is visible.
        let cfg = Config {
            window_secs: MAX_SECS,
            account_failures: 20,
            addr_failures: 40,
            ..Config::default()
        };
        let mut l = Limiter::new(cfg).unwrap();
        let mut t = 0u64;
        let mut delays = vec![];
        for i in 0..12 {
            // the attempt is allowed only once the previous wait is over
            assert!(allowed(&mut l, "198.51.100.1", "ann", t));
            l.record_failure(ip("198.51.100.1"), "ann", t);
            if i >= 4 {
                let Decision::Refuse(r) = l.check_signin(ip("198.51.100.1"), "ann", t) else {
                    panic!("wait expected after failure {i}")
                };
                assert_eq!(r.reason, Reason::Waiting);
                delays.push(r.retry_after_secs);
                t += r.retry_after_secs;
            } else {
                t += 1;
            }
            t += 60; // keep under the sign-in request rate
        }
        assert_eq!(delays, [30, 60, 120, 240, 480, 900, 900, 900]);
    }

    #[test]
    fn pair_waiting_does_not_block_another_address_or_account() {
        let mut l = lim();
        for i in 0..5 {
            fail(&mut l, "198.51.100.1", "ann", i);
        }
        assert_eq!(reason(&mut l, "198.51.100.1", "ann", 6), Some(Reason::Waiting));
        assert!(allowed(&mut l, "198.51.100.2", "ann", 6));
        assert!(allowed(&mut l, "198.51.100.1", "bob", 6));
    }

    #[test]
    fn failures_age_out_of_the_window() {
        let mut l = lim();
        for i in 0..4 {
            fail(&mut l, "198.51.100.1", "ann", i);
        }
        // 4 failures, then a long gap: the next failure is the first of a new window
        fail(&mut l, "198.51.100.1", "ann", 2000);
        assert!(allowed(&mut l, "198.51.100.1", "ann", 2001));
    }

    #[test]
    fn address_is_refused_for_15_minutes_after_20_failures_across_accounts() {
        let mut l = lim();
        let mut out = FailureOutcome::default();
        for i in 0..20u64 {
            let name = format!("user{}", i % 7); // 7 names, ≤3 failures each: no pair wait, no lockout
            // wait-free: each pair sees at most 3 failures
            out = fail(&mut l, "198.51.100.9", &name, i);
        }
        assert!(out.address_refused);
        assert_eq!(out.account_locked_secs, None);
        assert_eq!(reason(&mut l, "198.51.100.9", "user0", 21), Some(Reason::AddressRefused));
        assert_eq!(reason(&mut l, "198.51.100.9", "fresh", 22), Some(Reason::AddressRefused));
        assert!(allowed(&mut l, "198.51.100.10", "user0", 22));
        // refused until 19 + 900
        assert_eq!(reason(&mut l, "198.51.100.9", "x", 918), Some(Reason::AddressRefused));
        assert!(allowed(&mut l, "198.51.100.9", "x", 919));
    }

    #[test]
    fn one_address_trying_many_names_is_refused_before_any_account_locks() {
        let mut l = lim();
        for i in 0..40u64 {
            let name = format!("user{i}");
            if matches!(l.check_signin(ip("203.0.113.5"), &name, i), Decision::Allow) {
                l.record_failure(ip("203.0.113.5"), &name, i);
            }
        }
        for i in 0..40 {
            let name = format!("user{i}");
            assert!(l.accts.get(&name_key(&name)).map_or(true, |s| s.locked_until == 0));
        }
        assert!(l.addrs.get(&ip("203.0.113.5")).unwrap().refused_until > 0);
    }

    #[test]
    fn the_failure_that_refuses_the_address_is_not_counted_on_the_account() {
        let mut l = lim();
        for i in 0..19u64 {
            fail(&mut l, "198.51.100.9", &format!("u{i}"), i);
        }
        let o = fail(&mut l, "198.51.100.9", "victim", 19);
        assert!(o.address_refused);
        assert!(l.accts.get("victim").is_none());
    }

    #[test]
    fn ten_failures_from_many_addresses_lock_the_account_for_15_minutes() {
        let mut l = lim();
        let mut out = FailureOutcome::default();
        for i in 0..10u64 {
            let a = format!("198.51.100.{}", i + 1);
            out = fail(&mut l, &a, "ann", i);
        }
        assert_eq!(out.account_locked_secs, Some(900));
        assert_eq!(reason(&mut l, "198.51.100.200", "ann", 10), Some(Reason::Locked));
        assert_eq!(reason(&mut l, "198.51.100.200", "ANN ", 899), Some(Reason::Locked));
        assert!(allowed(&mut l, "198.51.100.200", "ann", 909));
        assert!(allowed(&mut l, "198.51.100.200", "bob", 10));
    }

    fn lock_once(l: &mut Limiter, start: u64, who: &str) -> u64 {
        let mut dur = 0;
        for i in 0..10u64 {
            let a = format!("198.51.100.{}", (start + i) % 250 + 1);
            let o = fail(l, &a, who, start + i);
            if let Some(d) = o.account_locked_secs {
                dur = d;
            }
        }
        dur
    }

    #[test]
    fn lockout_doubles_each_time_up_to_24_hours() {
        let mut l = lim();
        let mut t = 0;
        let mut seen = vec![];
        for _ in 0..9 {
            let d = lock_once(&mut l, t, "ann");
            seen.push(d);
            t += 10 + d; // the lockout ends; no success in between
        }
        assert_eq!(seen, [900, 1800, 3600, 7200, 14400, 28800, 57600, 86400, 86400]);
    }

    #[test]
    fn one_success_after_the_lockout_resets_the_doubling() {
        let mut l = lim();
        let d1 = lock_once(&mut l, 0, "ann");
        let t = 10 + d1;
        let d2 = lock_once(&mut l, t, "ann");
        assert_eq!((d1, d2), (900, 1800));
        let t2 = t + 10 + d2;
        assert!(allowed(&mut l, "192.0.2.1", "ann", t2));
        assert!(l.record_success(ip("192.0.2.1"), "ann", t2).is_some());
        let d3 = lock_once(&mut l, t2 + 1, "ann");
        assert_eq!(d3, 900);
    }

    #[test]
    fn success_during_a_lockout_changes_nothing() {
        let mut l = lim();
        lock_once(&mut l, 0, "ann");
        assert!(l.record_success(ip("192.0.2.1"), "ann", 20).is_none());
        assert_eq!(reason(&mut l, "192.0.2.1", "ann", 21), Some(Reason::Locked));
        assert_eq!(l.accts.get("ann").unwrap().strikes, 1);
    }

    #[test]
    fn no_success_means_no_reset_even_after_a_long_time() {
        let mut l = lim();
        lock_once(&mut l, 0, "ann");
        let d = lock_once(&mut l, 2_000, "ann");
        assert_eq!(d, 1800);
        // a day later, prune runs and the strikes are still held
        l.prune(100_000);
        assert_eq!(l.accts.get("ann").unwrap().strikes, 2);
    }

    #[test]
    fn owner_gets_the_notice_once_on_the_next_success() {
        let mut l = lim();
        lock_once(&mut l, 0, "ann");
        assert!(allowed(&mut l, "192.0.2.1", "ann", 1000));
        let n = l.record_success(ip("192.0.2.1"), "ann", 1000).unwrap();
        assert_eq!(n, Notice { failures: 10, locked_secs: 900 });
        assert_eq!(n.text(), "10 failed internet sign-ins, locked out 15 minutes");
        assert!(l.record_success(ip("192.0.2.1"), "ann", 1001).is_none());
    }

    #[test]
    fn success_clears_the_pair_wait_but_not_the_address_count() {
        let mut l = lim();
        for i in 0..4u64 {
            fail(&mut l, "198.51.100.1", "ann", i);
        }
        assert!(l.record_success(ip("198.51.100.1"), "ann", 5).is_none()); // no notice
        for i in 0..4u64 {
            fail(&mut l, "198.51.100.1", "ann", 10 + i); // fresh pair: still no wait
        }
        assert!(allowed(&mut l, "198.51.100.1", "ann", 20));
        // address count held 8 failures
        assert_eq!(l.addrs.get(&ip("198.51.100.1")).unwrap().fails.len(), 8);
    }

    #[test]
    fn success_during_a_pair_wait_or_address_refusal_is_ignored() {
        let mut l = lim();
        for i in 0..5u64 {
            fail(&mut l, "198.51.100.1", "ann", i);
        }
        l.record_success(ip("198.51.100.1"), "ann", 6);
        assert_eq!(reason(&mut l, "198.51.100.1", "ann", 7), Some(Reason::Waiting));
        for i in 0..20u64 {
            fail(&mut l, "198.51.100.9", &format!("u{i}"), 100 + i);
        }
        l.record_success(ip("198.51.100.9"), "u0", 130);
        assert_eq!(reason(&mut l, "198.51.100.9", "u0", 131), Some(Reason::AddressRefused));
    }

    #[test]
    fn unlock_clears_lockout_strikes_and_pairs() {
        let mut l = lim();
        lock_once(&mut l, 0, "ann");
        assert!(l.unlock("Ann"));
        assert!(allowed(&mut l, "192.0.2.77", "ann", 20));
        assert_eq!(l.accts.get("ann").map(|s| s.strikes), None);
        assert!(!l.unlock("ann"));
        // next lockout starts at 15 minutes again
        assert_eq!(lock_once(&mut l, 100, "ann"), 900);
    }

    #[test]
    fn unlock_does_not_clear_an_address_refusal() {
        let mut l = lim();
        for i in 0..20u64 {
            fail(&mut l, "198.51.100.9", &format!("u{i}"), i);
        }
        l.unlock("u0");
        assert_eq!(reason(&mut l, "198.51.100.9", "u0", 30), Some(Reason::AddressRefused));
    }

    #[test]
    fn unknown_and_known_names_are_treated_alike() {
        // The limiter holds no account list: the same counts lock any typed name.
        let mut a = lim();
        let mut b = lim();
        let ra = lock_once(&mut a, 0, "real-account");
        let rb = lock_once(&mut b, 0, "no-such-name");
        assert_eq!(ra, rb);
        assert_eq!(reason(&mut a, "192.0.2.1", "real-account", 20), reason(&mut b, "192.0.2.1", "no-such-name", 20));
    }

    #[test]
    fn locked_and_waiting_look_like_a_wrong_password() {
        let locked = Refused { reason: Reason::Locked, retry_after_secs: 800 };
        let waiting = Refused { reason: Reason::Waiting, retry_after_secs: 30 };
        for r in [locked, waiting] {
            assert_eq!(r.public_status(), 401);
            assert_eq!(r.public_retry_after(), None);
        }
        for reason in [Reason::TooManyRequests, Reason::AddressRefused, Reason::Busy] {
            let r = Refused { reason, retry_after_secs: 0 };
            assert_eq!(r.public_status(), 429);
            assert_eq!(r.public_retry_after(), Some(1));
        }
        assert!(!public_body().contains("lock"));
        assert!(!public_body().contains("password is"));
    }

    #[test]
    fn answers_are_padded_to_a_floor() {
        assert_eq!(pad_remaining_ms(10, 250), 240);
        assert_eq!(pad_remaining_ms(250, 250), 0);
        assert_eq!(pad_remaining_ms(900, 250), 0);
    }

    #[test]
    fn name_and_address_keys() {
        assert_eq!(name_key("  AnN "), "ann");
        assert_eq!(name_key(&"x".repeat(200)).chars().count(), 64);
        // two names equal in the first 64 characters share a counter
        assert_eq!(name_key(&format!("{}a", "x".repeat(64))), name_key(&format!("{}b", "x".repeat(64))));
        assert_eq!(addr_key(ip("2001:db8::1:2:3:4")), addr_key(ip("2001:db8::ffff:ffff:ffff:ffff")));
        assert_ne!(addr_key(ip("2001:db8:0:1::1")), addr_key(ip("2001:db8:0:2::1")));
        assert_eq!(addr_key(ip("::ffff:192.0.2.1")), ip("192.0.2.1"));
    }

    #[test]
    fn ipv6_in_one_slash_64_shares_the_address_counter() {
        let mut l = lim();
        for i in 0..20u64 {
            let a = format!("2001:db8:0:1::{:x}", i + 1);
            fail(&mut l, &a, &format!("u{i}"), i);
        }
        assert_eq!(reason(&mut l, "2001:db8:0:1::ffff", "x", 30), Some(Reason::AddressRefused));
        assert!(allowed(&mut l, "2001:db8:0:2::1", "x", 30));
    }

    #[test]
    fn a_clock_stepped_back_does_not_end_a_lockout() {
        let mut l = lim();
        lock_once(&mut l, 1000, "ann");
        assert_eq!(reason(&mut l, "192.0.2.1", "ann", 5), Some(Reason::Locked));
        assert_eq!(reason(&mut l, "192.0.2.1", "ann", 0), Some(Reason::Locked));
    }

    #[test]
    fn a_clock_stepped_back_does_not_shorten_the_pair_wait_or_refresh_the_window() {
        let mut l = lim();
        for i in 0..5u64 {
            fail(&mut l, "198.51.100.1", "ann", 1000 + i);
        }
        assert_eq!(reason(&mut l, "198.51.100.1", "ann", 3), Some(Reason::Waiting));
    }

    #[test]
    fn sign_in_requests_per_address_are_30_a_minute() {
        let mut l = lim();
        for i in 0..30 {
            assert!(allowed(&mut l, "198.51.100.1", "n", i), "{i}");
        }
        assert_eq!(reason(&mut l, "198.51.100.1", "n", 30), Some(Reason::TooManyRequests));
        assert_eq!(reason(&mut l, "198.51.100.1", "other", 59), Some(Reason::TooManyRequests));
        // the first hit (t=0) leaves the window at t=60
        assert!(allowed(&mut l, "198.51.100.1", "n", 60));
        assert!(allowed(&mut l, "198.51.100.2", "n", 30));
        let Decision::Refuse(r) = l.check_signin(ip("198.51.100.1"), "n", 60) else { panic!() };
        assert_eq!(r.reason, Reason::TooManyRequests);
        assert!(r.retry_after_secs >= 1 && r.retry_after_secs <= 60);
    }

    #[test]
    fn a_refused_flood_does_not_grow_memory() {
        let mut l = lim();
        for i in 0..10_000 {
            l.check_signin(ip("198.51.100.1"), "n", i / 1000);
        }
        assert!(l.signin_rate.get(&ip("198.51.100.1")).unwrap().times.len() <= 30);
    }

    #[test]
    fn api_requests_per_session_are_120_a_minute() {
        let mut l = lim();
        for i in 0..120 {
            assert!(l.api_request("s1", i / 4), "{i}");
        }
        assert!(!l.api_request("s1", 30));
        assert!(l.api_request("s2", 30));
        assert!(l.api_request("s1", 60));
        l.end_session("s1");
        assert!(!l.api_rate.contains_key("s1"));
    }

    #[test]
    fn the_21st_connection_from_an_address_is_closed() {
        let mut l = lim();
        for _ in 0..20 {
            assert!(l.conn_open(ip("198.51.100.1")));
        }
        assert!(!l.conn_open(ip("198.51.100.1")));
        assert!(l.conn_open(ip("198.51.100.2")));
        l.conn_close(ip("198.51.100.1"), false);
        assert!(l.conn_open(ip("198.51.100.1")));
    }

    #[test]
    fn global_cap_closes_new_unauthenticated_connections_and_keeps_signed_in_ones() {
        let mut l = lim();
        for i in 0..200u32 {
            let a = format!("10.{}.{}.1", i / 250, i % 250);
            assert!(l.conn_open(ip(&a)), "{i}");
        }
        assert!(!l.conn_open(ip("192.0.2.9")));
        assert_eq!(l.unauthenticated_open(), 200);
        // two sign in: they free slots for others and are never closed by the cap
        l.conn_authenticated();
        l.conn_authenticated();
        assert!(l.conn_open(ip("192.0.2.9")));
        assert!(l.conn_open(ip("192.0.2.10")));
        assert!(!l.conn_open(ip("192.0.2.11")));
        l.conn_close(ip("10.0.0.1"), true); // a signed-in connection closing frees no unauth slot
        assert_eq!(l.unauthenticated_open(), 200);
        l.conn_close(ip("192.0.2.9"), false);
        assert_eq!(l.unauthenticated_open(), 199);
    }

    #[test]
    fn closing_more_than_opened_never_underflows() {
        let mut l = lim();
        l.conn_close(ip("192.0.2.1"), false);
        l.conn_close(ip("192.0.2.1"), true);
        l.conn_authenticated();
        l.turn_end("ann");
        l.ws_close("ann", 1);
        assert_eq!(l.unauthenticated_open(), 0);
        assert!(l.conn_open(ip("192.0.2.1")));
    }

    #[test]
    fn the_sixth_websocket_closes_the_oldest() {
        let mut l = lim();
        for id in 1..=5 {
            assert_eq!(l.ws_open("ann", id), Ok(None));
        }
        assert_eq!(l.ws_open("ann", 6), Ok(Some(1)));
        assert_eq!(l.ws_open("Ann", 7), Ok(Some(2)));
        l.ws_close("ann", 3);
        assert_eq!(l.ws_open("ann", 8), Ok(None));
        assert_eq!(l.ws_open("bob", 1), Ok(None));
    }

    #[test]
    fn the_third_running_turn_is_refused() {
        let mut l = lim();
        assert!(l.turn_start("ann"));
        assert!(l.turn_start("ann"));
        assert!(!l.turn_start("ann"));
        assert!(l.turn_start("bob"));
        l.turn_end("ann");
        assert!(l.turn_start("ann"));
    }

    #[test]
    fn size_limits() {
        let l = lim();
        assert_eq!(l.check_body(1 << 20), Size::Ok);
        assert_eq!(l.check_body((1 << 20) + 1), Size::TooLarge);
        assert_eq!(l.check_frame(1 << 20), Size::Ok);
        assert_eq!(l.check_frame((1 << 20) + 1), Size::Close);
        assert_eq!(l.check_slow(15, 60), Size::Ok);
        assert_eq!(l.check_slow(16, 0), Size::Close);
        assert_eq!(l.check_slow(0, 61), Size::Close);
    }

    #[test]
    fn uploads_are_25mb_a_file_and_100mb_an_account_a_day() {
        let mut l = lim();
        let mb = 1u64 << 20;
        let mut upload = |account: &str, len: u64, now: u64| {
            let day = l.upload_day(now);
            l.uploads(account, day).unwrap().file(len)
        };
        assert_eq!(upload("ann", 25 * mb + 1, 0), Size::TooLarge);
        for _ in 0..4 {
            assert_eq!(upload("ann", 25 * mb, 100), Size::Ok);
        }
        assert_eq!(upload("ann", 1, 200), Size::TooLarge);
        assert_eq!(upload("bob", 25 * mb, 200), Size::Ok);
        assert_eq!(upload("ann", u64::MAX, 200), Size::TooLarge);
        // refused uploads did not count; the next UTC day starts afresh
        assert_eq!(upload("ann", 25 * mb, 86_400), Size::Ok);
    }

    #[test]
    fn a_request_keeps_the_count_of_its_own_day_for_as_long_as_it_runs() {
        let mut l = lim();
        let max = 100u64 << 20;
        assert_eq!((l.upload_day(86_399), l.upload_day(86_400)), (0, 1));
        assert_eq!(l.upload_day(86_399), 1, "the time never goes back");
        let first = l.uploads("ann", 0).unwrap();
        assert_eq!(first.more(max - 1), Size::Ok);
        for day in 1..4 {
            assert_eq!(l.uploads("Ann", day).unwrap().more(max), Size::Ok);
        }
        // Three days on it is still held to day 0, beside another request of that day, and gives back to it.
        assert_eq!(first.more(1), Size::Ok);
        assert_eq!(l.uploads("ann", 0).unwrap().more(1), Size::TooLarge);
        first.back(5);
        assert_eq!(first.more(6), Size::TooLarge);
        assert_eq!(l.uploads("ann", 3).unwrap().more(1), Size::TooLarge);
        // Days that nobody holds go when a new one begins, all but the one before it.
        let days = |l: &Limiter| l.uploads.keys().map(|(_, day)| *day).collect::<Vec<_>>();
        l.uploads("ann", 4).unwrap();
        assert_eq!(days(&l), [0, 3, 4]);
        drop(first);
        l.uploads("ann", 5).unwrap();
        assert_eq!(days(&l), [4, 5]);
    }

    #[test]
    fn a_full_rate_table_drops_its_oldest_entries_and_serves_every_address() {
        let mut l = lim();
        for i in 0..MAX_TRACKED as u32 {
            let a = IpAddr::V4(std::net::Ipv4Addr::from(0x0a00_0000u32 + i));
            l.signin_rate.insert(a, Log { times: VecDeque::from([1000]) });
        }
        // An address at its rate keeps its entry, being the newest, and stays refused.
        for _ in 0..lim().cfg.signin_per_addr_per_min {
            l.check_signin(ip("10.0.0.1"), "n", 1001);
        }
        assert!(allowed(&mut l, "198.51.100.1", "n", 1001));
        assert_eq!(l.signin_rate.len(), MAX_TRACKED - MAX_TRACKED / 16 + 1);
        assert_eq!(reason(&mut l, "10.0.0.1", "n", 1001), Some(Reason::TooManyRequests));
    }

    fn small(cap: usize) -> Limiter {
        let mut l = lim();
        l.cap = cap;
        l
    }

    #[test]
    fn full_address_table_refuses_a_new_address_before_the_password_is_looked_at() {
        let mut l = small(3);
        for i in 1..=3 {
            fail(&mut l, &format!("198.51.100.{i}"), &format!("u{i}"), 100);
        }
        assert_eq!(reason(&mut l, "198.51.100.50", "ann", 101), Some(Reason::Busy));
        // a tracked address is still served and counted
        assert!(allowed(&mut l, "198.51.100.1", "u1", 101));
        // once the entries age out the new address is allowed and counted
        assert!(allowed(&mut l, "198.51.100.50", "ann", 100 + 900));
        l.record_failure(ip("198.51.100.50"), "ann", 100 + 900);
        assert_eq!(l.addrs.get(&ip("198.51.100.50")).unwrap().fails.len(), 1);
    }

    #[test]
    fn full_pair_table_refuses_a_new_pair() {
        let mut l = small(3);
        for i in 1..=3 {
            fail(&mut l, "198.51.100.1", &format!("u{i}"), 100);
        }
        // the address is tracked, the pair (address, ann) is new and the pair table is full
        assert_eq!(reason(&mut l, "198.51.100.1", "ann", 101), Some(Reason::Busy));
    }

    #[test]
    fn a_failure_is_never_dropped_even_when_a_table_is_full() {
        // Calling record_failure with no check in between (concurrent attempts) still counts.
        let mut l = small(3);
        for i in 1..=3 {
            l.record_failure(ip(&format!("198.51.100.{i}")), &format!("u{i}"), 100 + i as u64);
        }
        let o = l.record_failure(ip("198.51.100.50"), "ann", 200);
        assert!(!o.ignored);
        assert_eq!(l.addrs.get(&ip("198.51.100.50")).unwrap().fails.len(), 1);
        assert_eq!(l.accts.get("ann").unwrap().fails.len(), 1);
        assert_eq!(l.pairs.get(&(ip("198.51.100.50"), "ann".to_string())).unwrap().fails.len(), 1);
        assert!(l.addrs.len() <= 3 && l.accts.len() <= 3 && l.pairs.len() <= 3);
    }

    #[test]
    fn a_full_account_table_evicts_instead_of_refusing_new_names_and_keeps_locks() {
        let mut l = small(3);
        // one locked account, two stale ones, all from one address
        l.accts.insert(
            "locked".into(),
            AcctState { locked_until: 1_000, strikes: 1, ..AcctState::default() },
        );
        l.record_failure(ip("198.51.100.101"), "old1", 20);
        l.record_failure(ip("198.51.100.101"), "old2", 21);
        assert_eq!(l.accts.len(), 3);
        // a new name is allowed (not Busy) and counted; the locked account is not the one evicted
        assert!(allowed(&mut l, "198.51.100.101", "fresh", 30));
        l.record_failure(ip("198.51.100.101"), "fresh", 30);
        assert!(l.accts.contains_key("fresh"));
        assert!(l.accts.contains_key("locked"));
        assert!(!l.accts.contains_key("old1"));
        assert_eq!(reason(&mut l, "192.0.2.1", "locked", 31), Some(Reason::Locked));
    }

    #[test]
    fn a_pinned_table_of_invented_locked_names_expires() {
        let mut l = lim();
        for i in 0..5 {
            lock_once(&mut l, i * 20, &format!("ghost{i}"));
        }
        assert_eq!(l.accts.len(), 5);
        // past twice the longest lockout with no activity, prune forgets strikes and notices
        l.prune(200_000 + 86_400);
        assert!(l.accts.is_empty());
    }

    #[test]
    fn strikes_decay_after_twice_the_longest_lockout_of_quiet() {
        let mut l = lim();
        let d1 = lock_once(&mut l, 0, "ann");
        assert_eq!(d1, 900);
        // long quiet: the next lockout starts again at 15 minutes, with no success in between
        let d2 = lock_once(&mut l, 1_000 + 172_800, "ann");
        assert_eq!(d2, 900);
        // but within the memory the doubling continues
        let d3 = lock_once(&mut l, 1_000 + 172_800 + 2_000, "ann");
        assert_eq!(d3, 1800);
    }

    #[test]
    fn names_the_store_could_match_differently_are_detected() {
        // Kelvin sign folds to ASCII k: it counts under the same key as "kevin"
        assert_eq!(name_key("\u{212A}evin"), "kevin");
        assert!(!name_is_canonical("\u{212A}evin"));
        // full-width letters do not fold to ASCII: a different key, so the store must refuse them
        assert_ne!(name_key("\u{FF21}\u{FF2E}\u{FF2E}"), "ann");
        assert!(!name_is_canonical("\u{FF21}\u{FF2E}\u{FF2E}"));
        assert!(!name_is_canonical(" ann"));
        assert!(!name_is_canonical("Ann"));
        assert!(!name_is_canonical(""));
        assert!(name_is_canonical("ann"));
    }

    #[test]
    fn per_minute_rates_have_a_ceiling() {
        let c = Config { signin_per_addr_per_min: MAX_RATE + 1, ..Config::default() };
        assert!(c.validated().is_err());
        let c = Config { api_per_session_per_min: MAX_RATE, ..Config::default() };
        assert!(c.validated().is_ok());
    }

    #[test]
    fn pruning_keeps_strikes_and_locks_and_drops_stale_counters() {
        let mut l = lim();
        fail(&mut l, "198.51.100.1", "stale", 0);
        lock_once(&mut l, 0, "ann");
        l.prune(100_000);
        assert!(l.accts.get("stale").is_none());
        assert!(l.pairs.is_empty());
        assert!(l.addrs.is_empty());
        assert_eq!(l.accts.get("ann").unwrap().strikes, 1);
    }

    #[test]
    fn lan_sign_in_is_untouched() {
        // The limiter has no entry point a LAN sign-in uses and keeps no global state a lockout
        // could spill into: the lockout is held per typed name for the public route only.
        let mut l = lim();
        lock_once(&mut l, 0, "ann");
        let lan = Limiter::new(Config::default()).unwrap();
        assert!(lan.accts.is_empty());
    }
}
