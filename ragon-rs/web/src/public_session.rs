//! The session store of the public listener (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §6, PW-29 to
//! PW-31): the cookie holds a random id, the node holds the token set, and a session ends when
//! either lifetime passes, on sign-out, on a password change or on `deny`.
//!
//! Pure and clock-driven like `public_limits.rs`: the caller passes the time in whole seconds.
//!
//! Fail closed:
//! - the id is 256 bits of the system's generator; the store is keyed by its SHA-256, so a dump of
//!   the table is not a list of working cookies;
//! - idle 12 hours and absolute 14 days (the default), both `>=`: a session exactly at the limit is
//!   over; activity extends the idle time, never the absolute lifetime;
//! - the clock is made monotonic (a clock stepped back never revives a session);
//! - the table is bounded; when it is full after dropping the expired, a new session is refused;
//! - every way a session ends hands its token set to [`Store::take_revocations`], so the caller
//!   revokes the primary's refresh token it holds (PW-30). The tokens are never in any answer;
//!   `Tokens` has no `Debug` that prints them.
//!
//! The store is in memory: a restart ends every session (nobody stays signed in by accident) but the
//! refresh tokens of those sessions are not revoked, because they are gone with the process. The
//! journal that closes that gap is a later row (the report of PW6 lists it).

use std::collections::BTreeMap;
use std::fmt;

use crate::auth::random_hex;
use crate::auth::sha256_hex;

/// Idle timeout (PW-30).
pub const IDLE_SECS: u64 = 12 * 3600;
/// Absolute lifetime (PW-30).
pub const ABSOLUTE_SECS: u64 = 14 * 86_400;
/// Sessions the table holds at most.
pub const MAX_SESSIONS: usize = 10_000;
/// Sessions one account holds at most; the oldest is ended when a new one is made.
pub const MAX_PER_ACCOUNT: usize = 20;
/// The length of a session id in hex characters (256 bits).
pub const ID_HEX: usize = 64;
/// The method field of a session (PW-28): a later factor adds a value, not a migration.
pub const METHOD_PASSWORD: &str = "password";

/// The primary's token set, kept on the node only.
#[derive(Clone, PartialEq, Eq)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
}

impl fmt::Debug for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Tokens(..)")
    }
}

/// What a sign-in hands the store.
pub struct NewSession {
    pub account: String,
    pub role: String,
    pub tokens: Tokens,
    /// The account's password epoch when the password was checked (see `public_signin::Standing`).
    pub epoch: u64,
    /// AUTH §9: the page may only change the password (PW-5).
    pub must_change: bool,
}

/// A session as the rest of the listener sees it: no tokens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    /// The store key (the SHA-256 of the cookie id): the limiter's key for the session.
    pub key: String,
    /// A short public name for the session, for the list and `DELETE` (not enough to use it).
    pub handle: String,
    pub account: String,
    pub role: String,
    pub epoch: u64,
    pub must_change: bool,
    pub method: &'static str,
    pub created: u64,
    pub last_seen: u64,
    /// The per-session token of PW-32.
    pub csrf: String,
}

struct Entry {
    view: View,
    tokens: Tokens,
    /// When the primary last confirmed the session (PW-31; `public_signin::Upstream`).
    checked: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub idle_secs: u64,
    pub absolute_secs: u64,
    pub max_sessions: usize,
    pub max_per_account: usize,
}

impl Default for Config {
    fn default() -> Self {
        Config { idle_secs: IDLE_SECS, absolute_secs: ABSOLUTE_SECS, max_sessions: MAX_SESSIONS, max_per_account: MAX_PER_ACCOUNT }
    }
}

impl Config {
    /// The configuration, or why it is refused: zero never means "no limit".
    pub fn validated(self) -> Result<Config, String> {
        if self.idle_secs == 0 || self.absolute_secs == 0 {
            return Err("session lifetimes must be at least 1 second".into());
        }
        if self.idle_secs > self.absolute_secs {
            return Err("idle_secs exceeds absolute_secs".into());
        }
        if self.absolute_secs > 90 * 86_400 {
            return Err("absolute_secs is above 90 days".into());
        }
        if self.max_sessions == 0 || self.max_per_account == 0 {
            return Err("session counts must be at least 1".into());
        }
        Ok(self)
    }
}

/// The store is full and nothing in it has expired, or the revoke queue is at its limit.
#[derive(Debug, PartialEq, Eq)]
pub struct Full;

pub struct Store {
    cfg: Config,
    high: u64,
    sessions: BTreeMap<String, Entry>,
    revoke: Vec<Tokens>,
    revocations_in_flight: usize,
}

/// The store key of a cookie id.
pub fn key_of(id: &str) -> String {
    sha256_hex(id)
}

/// Whether `id` has the shape of one this store makes (checked before anything is hashed or looked up).
pub fn id_shape_ok(id: &str) -> bool {
    id.len() == ID_HEX && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Store {
    pub fn new(cfg: Config) -> Result<Store, String> {
        Ok(Store { cfg: cfg.validated()?, high: 0, sessions: BTreeMap::new(), revoke: Vec::new(), revocations_in_flight: 0 })
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    fn tick(&mut self, now: u64) -> u64 {
        if now > self.high {
            self.high = now;
        }
        self.high
    }

    fn over(&self, v: &View, now: u64) -> bool {
        now >= v.last_seen.saturating_add(self.cfg.idle_secs) || now >= v.created.saturating_add(self.cfg.absolute_secs)
    }

    fn drop_key(&mut self, key: &str) -> bool {
        match self.sessions.remove(key) {
            Some(e) => {
                self.revoke.push(e.tokens);
                true
            }
            None => false,
        }
    }

    /// Ends every session past a lifetime; returns how many.
    pub fn sweep(&mut self, now: u64) -> usize {
        let now = self.tick(now);
        let dead: Vec<String> = self.sessions.iter().filter(|(_, e)| self.over(&e.view, now)).map(|(k, _)| k.clone()).collect();
        for k in &dead {
            self.drop_key(k);
        }
        dead.len()
    }

    /// Makes a session; returns the cookie id (shown once) and the view.
    pub fn create(&mut self, new: NewSession, now: u64) -> Result<(String, View), Full> {
        let now = self.tick(now);
        if self.backlogged() {
            self.revoke.push(new.tokens);
            return Err(Full);
        }
        if self.sessions.len() >= self.cfg.max_sessions {
            self.sweep(now);
            if self.sessions.len() >= self.cfg.max_sessions {
                // Hand the tokens back to be revoked: the sign-in that fails here must not leave a
                // live refresh token behind.
                self.revoke.push(new.tokens);
                return Err(Full);
            }
        }
        let mine: Vec<(u64, String)> = self.sessions.iter().filter(|(_, e)| e.view.account == new.account).map(|(k, e)| (e.view.created, k.clone())).collect();
        if mine.len() >= self.cfg.max_per_account {
            let mut mine = mine;
            mine.sort();
            let excess = mine.len() + 1 - self.cfg.max_per_account;
            for (_, k) in mine.into_iter().take(excess) {
                self.drop_key(&k);
            }
        }
        let id = random_hex(ID_HEX / 2);
        let key = key_of(&id);
        let view = View {
            handle: key[..16].to_string(),
            key: key.clone(),
            account: new.account,
            role: new.role,
            epoch: new.epoch,
            must_change: new.must_change,
            method: METHOD_PASSWORD,
            created: now,
            last_seen: now,
            csrf: random_hex(32),
        };
        self.sessions.insert(key, Entry { view: view.clone(), tokens: new.tokens, checked: now });
        Ok((id, view))
    }

    /// One opaque refresh credential and the number of unexpired sessions for each account.
    pub(crate) fn usage_counts(&self, now: u64) -> Vec<(String, usize)> {
        let mut counts = BTreeMap::new();
        for entry in self.sessions.values().filter(|entry| !self.over(&entry.view, now.max(self.high))) {
            let (_, count) = counts.entry(&entry.view.account).or_insert((&entry.tokens.refresh, 0));
            *count += 1;
        }
        counts.into_values().map(|(refresh, count)| (refresh.clone(), count)).collect()
    }

    /// The live session of a cookie id, with its idle time restarted. An expired session is ended
    /// and its tokens queued for revocation.
    pub fn lookup(&mut self, id: &str, now: u64) -> Option<View> {
        let key = self.peek(id, now)?.key;
        self.touch(&key, now)
    }

    /// The live session of a cookie id, its idle time NOT restarted: for a request that may still
    /// be refused. An expired session is ended, as in `lookup`.
    pub fn peek(&mut self, id: &str, now: u64) -> Option<View> {
        if !id_shape_ok(id) {
            return None;
        }
        self.live(&key_of(id), now)
    }

    /// Restarts the idle time of the live session with this store key.
    pub fn touch(&mut self, key: &str, now: u64) -> Option<View> {
        self.live(key, now)?;
        let now = self.tick(now);
        let e = self.sessions.get_mut(key)?;
        e.view.last_seen = now;
        Some(e.view.clone())
    }

    /// The live session with this store key, its idle time NOT restarted: what an open WebSocket's
    /// check reads, so a socket alone never keeps a session past its idle timeout. A session past a
    /// lifetime is ended (its tokens queued for revocation) and None returned.
    pub fn live(&mut self, key: &str, now: u64) -> Option<View> {
        let now = self.tick(now);
        let dead = self.over(&self.sessions.get(key)?.view, now);
        if dead {
            self.drop_key(key);
            return None;
        }
        self.sessions.get(key).map(|e| e.view.clone())
    }

    /// The node-side access token of a live session, for the requests the node makes for it.
    pub fn access_token(&self, key: &str) -> Option<&str> {
        self.sessions.get(key).map(|e| e.tokens.access.as_str())
    }

    /// The token set of the session with this store key.
    pub fn tokens(&self, key: &str) -> Option<Tokens> {
        self.sessions.get(key).map(|e| e.tokens.clone())
    }

    /// Whether a session with this store key is live in the store.
    pub fn has(&self, key: &str) -> bool {
        self.sessions.contains_key(key)
    }

    /// The primary confirmed the session now, with a renewed token set when it gave one. The
    /// replaced set is not revoked: the primary rotated it away.
    pub fn upstream_seen(&mut self, key: &str, now: u64, renewed: Option<Tokens>) {
        let now = self.tick(now);
        if let Some(e) = self.sessions.get_mut(key) {
            e.checked = now;
            if let Some(t) = renewed {
                e.tokens = t;
            }
        }
    }

    /// Ends every session (the page is closing), their tokens queued for revocation.
    pub fn end_all(&mut self) -> usize {
        let all: Vec<String> = self.sessions.keys().cloned().collect();
        for key in &all {
            self.drop_key(key);
        }
        all.len()
    }

    /// Ends the session with this store key; true if there was one.
    pub fn end(&mut self, key: &str) -> bool {
        self.drop_key(key)
    }

    /// Ends the account's session with this handle; true if there was one. Another account's
    /// handle ends nothing.
    pub fn end_handle(&mut self, account: &str, handle: &str) -> bool {
        let key = self.sessions.iter().find(|(_, e)| e.view.account == account && e.view.handle == handle).map(|(k, _)| k.clone());
        match key {
            Some(k) => self.drop_key(&k),
            None => false,
        }
    }

    /// Ends every session of the account (password change, reset, `deny`, removal); returns how many.
    pub fn end_account(&mut self, account: &str) -> usize {
        let keys: Vec<String> = self.sessions.iter().filter(|(_, e)| e.view.account == account).map(|(k, _)| k.clone()).collect();
        for k in &keys {
            self.drop_key(k);
        }
        keys.len()
    }

    /// The account's live sessions, oldest first, as the Settings page lists them.
    pub fn list(&self, account: &str, now: u64) -> Vec<View> {
        let mut out: Vec<View> = self.sessions.values().filter(|e| e.view.account == account && !self.over(&e.view, now.max(self.high))).map(|e| e.view.clone()).collect();
        out.sort_by_key(|v| (v.created, v.key.clone()));
        out
    }

    /// Puts token sets back whose revoke was not confirmed. Never drops one: a refresh token lost
    /// here is a grant at the primary this node can no longer revoke (PW-30). The queue is kept
    /// small by backpressure instead ([`Store::backlogged`]): no new grant is asked for while it is
    /// at its limit.
    pub fn requeue(&mut self, tokens: Vec<Tokens>) {
        let mut all = tokens;
        all.append(&mut self.revoke);
        self.revoke = all;
    }

    /// The most token sets that may wait for a revoke before new sign-ins are held back.
    pub fn backlog_limit(&self) -> usize {
        self.cfg.max_sessions.saturating_mul(4)
    }

    /// Whether the revoke queue is at its limit (the primary has not confirmed revokes for long):
    /// the caller must not ask the primary for another grant, and [`Store::create`] refuses.
    pub fn backlogged(&self) -> bool {
        self.pending_revocations() >= self.backlog_limit()
    }

    /// Token sets queued or awaiting confirmation from the primary.
    pub fn pending_revocations(&self) -> usize {
        self.revoke.len() + self.revocations_in_flight
    }

    pub(super) fn begin_revocations(&mut self) -> Vec<Tokens> {
        self.revocations_in_flight += self.revoke.len();
        self.take_revocations()
    }

    pub(super) fn confirm_revocation(&mut self) {
        self.revocations_in_flight -= 1;
    }

    pub(super) fn retry_revocations(&mut self, tokens: Vec<Tokens>) {
        self.revocations_in_flight -= tokens.len();
        self.requeue(tokens);
    }

    /// The token sets of every session that ended since the last call: the caller revokes each
    /// refresh token at the primary.
    pub fn take_revocations(&mut self) -> Vec<Tokens> {
        std::mem::take(&mut self.revoke)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(n: &str) -> Tokens {
        Tokens { access: format!("access-{n}"), refresh: format!("refresh-{n}") }
    }

    fn new(account: &str, n: &str) -> NewSession {
        NewSession { account: account.into(), role: "user".into(), tokens: tokens(n), epoch: 1, must_change: false }
    }

    fn store() -> Store {
        Store::new(Config::default()).unwrap()
    }

    fn refresh_of(r: &[Tokens]) -> Vec<&str> {
        r.iter().map(|t| t.refresh.as_str()).collect()
    }

    #[test]
    fn the_id_is_256_bits_and_the_store_is_keyed_by_its_hash() {
        let mut s = store();
        let (id, v) = s.create(new("ann", "1"), 100).unwrap();
        assert_eq!(id.len(), 64);
        assert!(id_shape_ok(&id));
        assert_ne!(v.key, id);
        assert_eq!(v.key, key_of(&id));
        assert!(!s.sessions.contains_key(&id));
        let (id2, _) = s.create(new("ann", "2"), 100).unwrap();
        assert_ne!(id, id2);
        assert_ne!(v.csrf, s.lookup(&id2, 100).unwrap().csrf);
        assert!(v.csrf.len() >= 32);
        assert_eq!(v.method, "password");
    }

    #[test]
    fn junk_ids_find_nothing() {
        let mut s = store();
        let (id, _) = s.create(new("ann", "1"), 100).unwrap();
        for bad in ["", "x", &id[..63], &format!("{id}0"), &id.to_uppercase(), &key_of(&id)[..32]] {
            assert!(s.lookup(bad, 101).is_none(), "{bad}");
        }
        assert!(s.lookup(&id, 101).is_some());
    }

    #[test]
    fn the_idle_timeout_is_twelve_hours_and_exact() {
        let mut s = store();
        let (id, _) = s.create(new("ann", "1"), 1000).unwrap();
        assert!(s.lookup(&id, 1000 + IDLE_SECS - 1).is_some());
        // Activity restarted the idle time.
        assert!(s.lookup(&id, 1000 + 2 * IDLE_SECS - 2).is_some());
        assert!(s.lookup(&id, 1000 + 3 * IDLE_SECS - 2).is_none());
        assert_eq!(refresh_of(&s.take_revocations()), ["refresh-1"]);
        assert!(s.is_empty());
        // The exact boundary is over.
        let mut s = store();
        let (id, _) = s.create(new("ann", "2"), 5000).unwrap();
        assert!(s.lookup(&id, 5000 + IDLE_SECS).is_none());
    }

    #[test]
    fn the_absolute_lifetime_is_fourteen_days_and_activity_never_extends_it() {
        let mut s = store();
        let (id, _) = s.create(new("ann", "1"), 0).unwrap();
        let mut t = 0;
        while t + IDLE_SECS / 2 < ABSOLUTE_SECS {
            t += IDLE_SECS / 2;
            assert!(s.lookup(&id, t).is_some(), "t={t}");
        }
        assert!(s.lookup(&id, ABSOLUTE_SECS - 1).is_some());
        assert!(s.lookup(&id, ABSOLUTE_SECS).is_none());
        assert_eq!(refresh_of(&s.take_revocations()), ["refresh-1"]);
    }

    #[test]
    fn a_clock_stepped_back_never_revives_a_session() {
        let mut s = store();
        let (id, _) = s.create(new("ann", "1"), 1000).unwrap();
        assert!(s.lookup(&id, 1000 + IDLE_SECS + 5).is_none());
        let (id2, _) = s.create(new("ann", "2"), 10).unwrap();
        // Created "in the past" is taken as now (the high-water mark): lifetimes run from there.
        assert!(s.lookup(&id2, 20).is_some());
        assert!(s.lookup(&id2, 1000 + 2 * IDLE_SECS + 5).is_none());
    }

    #[test]
    fn every_way_to_end_a_session_queues_its_refresh_token() {
        let mut s = store();
        let (a, va) = s.create(new("ann", "a"), 10).unwrap();
        let (_b, _) = s.create(new("ann", "b"), 10).unwrap();
        let (_c, vc) = s.create(new("bob", "c"), 10).unwrap();
        // end by key (sign-out)
        assert!(s.end(&va.key));
        assert!(!s.end(&va.key));
        assert!(s.lookup(&a, 11).is_none());
        assert_eq!(refresh_of(&s.take_revocations()), ["refresh-a"]);
        // end by handle: only the owner's
        assert!(!s.end_handle("ann", &vc.handle));
        assert!(s.end_handle("bob", &vc.handle));
        assert_eq!(refresh_of(&s.take_revocations()), ["refresh-c"]);
        // end the account
        assert_eq!(s.end_account("ann"), 1);
        assert_eq!(refresh_of(&s.take_revocations()), ["refresh-b"]);
        // sweep
        s.create(new("cy", "d"), 20).unwrap();
        assert_eq!(s.sweep(20 + IDLE_SECS), 1);
        assert_eq!(refresh_of(&s.take_revocations()), ["refresh-d"]);
        assert!(s.take_revocations().is_empty());
    }

    #[test]
    fn a_full_table_refuses_and_still_revokes_the_refused_tokens() {
        let mut s = Store::new(Config { max_sessions: 2, ..Config::default() }).unwrap();
        s.create(new("a", "1"), 10).unwrap();
        s.create(new("b", "2"), 10).unwrap();
        assert_eq!(s.create(new("c", "3"), 11).err(), Some(Full));
        assert_eq!(s.len(), 2);
        assert_eq!(refresh_of(&s.take_revocations()), ["refresh-3"]);
        // Expired ones make room.
        assert!(s.create(new("c", "4"), 10 + IDLE_SECS).is_ok());
        let mut got = s.take_revocations();
        got.sort_by(|a, b| a.refresh.cmp(&b.refresh));
        assert_eq!(refresh_of(&got), ["refresh-1", "refresh-2"]);
    }

    #[test]
    fn a_requeue_past_the_limit_drops_nothing_and_holds_new_sessions_back() {
        let mut s = Store::new(Config { max_sessions: 2, ..Config::default() }).unwrap();
        let limit = s.backlog_limit();
        assert_eq!(limit, 8);
        let many: Vec<Tokens> = (0..limit + 5).map(|i| tokens(&i.to_string())).collect();
        s.requeue(many);
        assert_eq!(s.pending_revocations(), limit + 5);
        assert!(s.backlogged());
        // A new session is refused and its tokens join the queue to be revoked.
        assert_eq!(s.create(new("a", "x"), 10).err(), Some(Full));
        assert_eq!(s.len(), 0);
        let got = s.take_revocations();
        assert_eq!(got.len(), limit + 6);
        assert_eq!(got.iter().filter(|t| t.refresh == "refresh-x").count(), 1);
        for i in 0..limit + 5 {
            assert!(got.iter().any(|t| t.refresh == format!("refresh-{i}")), "{i}");
        }
        assert!(!s.backlogged());
        assert!(s.create(new("a", "y"), 11).is_ok());
    }

    #[test]
    fn an_account_holds_a_bounded_number_and_the_oldest_ends() {
        let mut s = Store::new(Config { max_per_account: 2, ..Config::default() }).unwrap();
        let (a, _) = s.create(new("ann", "1"), 10).unwrap();
        let (b, _) = s.create(new("ann", "2"), 11).unwrap();
        let (c, _) = s.create(new("ann", "3"), 12).unwrap();
        assert!(s.lookup(&a, 13).is_none());
        assert!(s.lookup(&b, 13).is_some());
        assert!(s.lookup(&c, 13).is_some());
        assert_eq!(refresh_of(&s.take_revocations()), ["refresh-1"]);
    }

    #[test]
    fn the_list_shows_only_the_accounts_live_sessions_without_secrets() {
        let mut s = store();
        s.create(new("ann", "1"), 10).unwrap();
        s.create(new("bob", "2"), 11).unwrap();
        let l = s.list("ann", 12);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].handle.len(), 16);
        assert!(s.list("ann", 10 + IDLE_SECS).is_empty());
        assert!(!format!("{:?}", tokens("zz")).contains("zz"));
    }

    #[test]
    fn a_configuration_with_a_zero_or_inverted_lifetime_is_refused() {
        for bad in [
            Config { idle_secs: 0, ..Config::default() },
            Config { absolute_secs: 0, ..Config::default() },
            Config { idle_secs: 10, absolute_secs: 5, ..Config::default() },
            Config { max_sessions: 0, ..Config::default() },
            Config { max_per_account: 0, ..Config::default() },
            Config { absolute_secs: 91 * 86_400, ..Config::default() },
        ] {
            assert!(Store::new(bad).is_err());
        }
    }
}
