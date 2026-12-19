//! Internet sign-in of the public listener (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §2, §6, §8: PW-4,
//! PW-5, PW-6, PW-28 to PW-32, PW-34, PW-43, PW-44).
//!
//! `Service` owns the limiter (`public_limits.rs`, row PW7), the session store (`public_session.rs`)
//! and the seams to everything outside this crate's pure code: the primary's accounts (`Accounts`),
//! the clock (whole seconds) and the pause used to even out answer times (`Timing`). Nothing here
//! opens a socket or starts a process; the tests drive it with stand-ins, and the live account store
//! is a later row.
//!
//! One sign-in path, the same for every outcome (PW-44):
//! 1. `Limiter::check_signin` (counts the request whatever the answer);
//! 2. the checks that need no password check: a name the store matches, an account not barred
//!    (PW-6), a password of 12 to 1024 characters (PW-4), no other sign-in of the same name in
//!    flight (so check, grant and record cannot be raced past a threshold by parallel guesses);
//! 3. exactly one grant-shaped call: the real password grant when every check passed, otherwise the
//!    dummy grant (a password check against a dummy record, discarded);
//! 4. `record_failure` for every allowed attempt that did not succeed (a wrong, an unknown, a barred,
//!    a short password and an unanswered grant count alike, so the onset of a refusal tells nothing about which);
//! 5. the answer is padded to a floor ([`Timing`]) and built by one function: status 401 and one body
//!    for every failure, no `Retry-After`; the limiter's own refusals (429) are about the address,
//!    not the account, and tell nothing of the name.
//!
//! The cookie holds a random id only; the tokens stay in the store (PW-29). Sessions end on
//! sign-out, password change, `deny` and either lifetime (PW-30, PW-31); every end revokes the
//! refresh token the node holds. A request with a session must also carry the per-session token in
//! `x-ragon-csrf` when it changes state, and a WebSocket upgrade carries it in the header or as the
//! `ragon-csrf.<token>` subprotocol, because a browser cannot set a header on a WebSocket (PW-32;
//! the spec is silent on the upgrade's carrier: this is the safer reading, the socket row must echo
//! the subprotocol). `Host` and `Origin` are checked by the listener's guard (`public.rs`).
//!
//! Memory only: a restart ends every session and clears every lockout.

use std::collections::BTreeSet;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::extract::Path;
use axum::extract::Request;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::HeaderValue;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header;
use axum::middleware::Next;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::any;
use axum::routing::delete;
use axum::routing::get;
use axum::routing::post;
use futures::future::BoxFuture;
use serde_json::Value;
use serde_json::json;

use crate::auth::cookies;
use crate::auth::same_secret;
use crate::public::ClientAddr;
use crate::public_journal::Journal;
use crate::public_limits::Decision;
use crate::public_limits::Limiter;
use crate::public_limits::NAME_CHARS;
use crate::public_limits::Reason;
use crate::public_limits::name_key;
use crate::public_limits::pad_remaining_ms;
use crate::public_log::AccessLog;
use crate::public_log::NoLog;
use crate::public_log::request_line;
use crate::public_log::signin_line;
use crate::public_limits::public_body;
use crate::public_session::NewSession;
use crate::public_session::Store;
use crate::public_session::Tokens;
use crate::public_session::View;

/// The session cookie: `__Host-` makes a browser refuse it unless it is `Secure`, `Path=/` and
/// carries no `Domain` (PW-29).
pub const SESSION_COOKIE: &str = "__Host-ragon_session";
pub const CSRF_HEADER: &str = "x-ragon-csrf";
pub const CSRF_SUBPROTOCOL: &str = "ragon-csrf.";
/// PW-4.
pub const MIN_PASSWORD_CHARS: usize = 12;
/// A longer password is refused uniformly: the check would cost more than a person ever needs.
pub const MAX_PASSWORD_CHARS: usize = 1024;
/// Every sign-in answer takes at least this long (PW-44). The live grant's cost is measured on the
/// box row; the floor must stay above it, or the padding hides nothing.
pub const DEFAULT_FLOOR_MS: u64 = 500;
/// The largest sign-in or password-change body read.
const BODY_MAX: usize = 8192;
/// The only paths a session that must change its password may use (PW-5).
pub const MUST_CHANGE_PATHS: [&str; 3] = ["/auth/password", "/auth/logout", "/auth/csrf"];

/// What the primary's password grant answered.
pub enum Grant {
    Granted(Granted),
    /// A wrong password, an unknown name, a service account (PW-3): not told apart.
    Denied,
    /// The primary could not be asked.
    Unavailable,
}

pub struct Granted {
    pub tokens: Tokens,
    pub role: String,
    /// AUTH §9 (PW-5).
    pub must_change: bool,
}

/// What the account store says about a name, read before the password is checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Standing {
    /// `ragon-admin web public deny` (PW-6).
    pub barred: bool,
    /// Changes whenever the account's password changes or the account is reset, on any node
    /// listener: a session made under another epoch is ended.
    pub epoch: u64,
    /// Local deny generation, independent of password changes on the primary.
    pub deny_generation: u64,
}

/// The primary's account store as the listener needs it. The live one is a later row.
pub trait Accounts: Send + Sync + 'static {
    /// None: no such account, a service account, or the store cannot say (fail closed).
    fn standing(&self, account: &str) -> Option<Standing>;
    /// The password grant of AUTH §5.4 for the canonical name.
    fn grant<'a>(&'a self, account: &'a str, password: &'a str) -> BoxFuture<'a, Grant>;
    /// The same work as `grant` against a dummy record, whose answer is discarded.
    fn dummy_grant<'a>(&'a self, password: &'a str) -> BoxFuture<'a, ()>;
    /// Changes the password after checking the old one; false when refused. The store enforces
    /// nothing about length: the listener does (PW-4).
    fn change_password<'a>(&'a self, account: &'a str, old: &'a str, new: &'a str) -> BoxFuture<'a, bool>;
    /// Revokes a refresh token at the primary (PW-30). False when it could not be done: the token
    /// stays queued and is tried again (the primary being down must not leave it live unrecorded).
    fn revoke<'a>(&'a self, tokens: Tokens) -> BoxFuture<'a, bool>;
}

/// The pause that evens out answer times, and the monotonic clock it is measured on.
pub trait Timing: Send + Sync + 'static {
    fn now_ms(&self) -> u64;
    fn sleep_ms(&self, ms: u64) -> BoxFuture<'_, ()>;
}

pub struct SystemTiming {
    start: tokio::time::Instant,
}

impl SystemTiming {
    pub fn new() -> SystemTiming {
        SystemTiming { start: tokio::time::Instant::now() }
    }
}

impl Default for SystemTiming {
    fn default() -> Self {
        Self::new()
    }
}

impl Timing for SystemTiming {
    fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
    }
    fn sleep_ms(&self, ms: u64) -> BoxFuture<'_, ()> {
        Box::pin(tokio::time::sleep(std::time::Duration::from_millis(ms)))
    }
}

/// Whole seconds of the wall clock.
pub fn system_clock() -> Arc<dyn Fn() -> u64 + Send + Sync> {
    Arc::new(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0))
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub floor_ms: u64,
    pub min_password_chars: usize,
}

impl Default for Config {
    fn default() -> Self {
        Config { floor_ms: DEFAULT_FLOOR_MS, min_password_chars: MIN_PASSWORD_CHARS }
    }
}

impl Config {
    pub fn validated(self) -> Result<Config, String> {
        if self.floor_ms == 0 || self.floor_ms > 30_000 {
            return Err("floor_ms must be between 1 and 30000".into());
        }
        // PW-4 is a floor the owner may raise, never lower.
        if self.min_password_chars < MIN_PASSWORD_CHARS || self.min_password_chars > MAX_PASSWORD_CHARS {
            return Err(format!("min_password_chars must be between {MIN_PASSWORD_CHARS} and {MAX_PASSWORD_CHARS}"));
        }
        Ok(self)
    }
}

/// Why a sign-in failed: for the node's log (PW-47), never sent to the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Signed,
    Refused(Reason),
    BadName,
    UnknownAccount,
    Barred,
    PasswordPolicy,
    InFlight,
    WrongPassword,
    Unavailable,
    StoreFull,
    /// The revoke queue is at its limit: no grant is asked for until the primary confirms some.
    RevokeBacklog,
    /// The refresh token could not be journaled (PW-30): the session was not opened.
    Journal,
}

/// An answer, built in one place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub body: String,
    pub set_cookie: Option<String>,
    pub retry_after: Option<u64>,
}

impl Reply {
    fn failure(status: u16, retry_after: Option<u64>) -> Reply {
        Reply {
            status,
            body: json!({ "error": "sign_in_failed", "error_description": public_body() }).to_string(),
            set_cookie: None,
            retry_after,
        }
    }

    pub fn into_response(self) -> Response {
        let mut r = Response::new(Body::from(self.body));
        *r.status_mut() = StatusCode::from_u16(self.status).unwrap_or(StatusCode::UNAUTHORIZED);
        r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if let Some(c) = self.set_cookie.and_then(|c| HeaderValue::from_str(&c).ok()) {
            r.headers_mut().insert(header::SET_COOKIE, c);
        }
        if let Some(s) = self.retry_after {
            r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(s));
        }
        r
    }
}

/// The cookie that carries a session id: exactly the attributes of PW-29, no `Domain`, no lifetime
/// (a browser session cookie; the node enforces the lifetimes).
pub fn session_cookie(id: &str) -> String {
    format!("{SESSION_COOKIE}={id}; Path=/; Secure; HttpOnly; SameSite=Strict")
}

/// The cookie that removes the session cookie (same attributes, so a browser matches it).
pub fn clearing_cookie() -> String {
    format!("{SESSION_COOKIE}=; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT")
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Held while a name's password is being checked; dropped with the request, however it ends.
struct InFlight {
    set: Arc<Mutex<BTreeSet<String>>>,
    key: String,
}

impl InFlight {
    fn take(set: &Arc<Mutex<BTreeSet<String>>>, key: &str) -> Option<InFlight> {
        let mut s = lock(set);
        if s.len() >= 10_000 || !s.insert(key.to_string()) {
            return None;
        }
        Some(InFlight { set: set.clone(), key: key.to_string() })
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        lock(&self.set).remove(&self.key);
    }
}

/// Tokens taken from the queue for revocation. Whatever is not confirmed when this is dropped, by
/// a failed revoke or a request that was cancelled mid-way, goes back to the queue.
struct Batch<'a> {
    store: &'a Mutex<Store>,
    held: Vec<(Tokens, bool)>,
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        let back: Vec<Tokens> = self.held.drain(..).filter(|(_, done)| !done).map(|(t, _)| t).collect();
        if !back.is_empty() {
            lock(self.store).retry_revocations(back);
        }
    }
}

/// After a failed revoke, the queue is left alone this long (seconds), so a primary that is down
/// is not asked again by every request.
const REVOKE_RETRY_SECS: u64 = 30;

pub struct Service {
    accounts: Arc<dyn Accounts>,
    limiter: Mutex<Limiter>,
    store: Mutex<Store>,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    timing: Arc<dyn Timing>,
    cfg: Config,
    in_flight: Arc<Mutex<BTreeSet<String>>>,
    revoke_not_before: Mutex<u64>,
    journal: Option<Arc<dyn Journal>>,
    log: Arc<dyn AccessLog>,
}

impl Service {
    /// The service, or why the configuration is refused: the listener must not start without it.
    pub fn new(
        accounts: Arc<dyn Accounts>,
        limits: crate::public_limits::Config,
        sessions: crate::public_session::Config,
        cfg: Config,
        clock: Arc<dyn Fn() -> u64 + Send + Sync>,
        timing: Arc<dyn Timing>,
    ) -> Result<Arc<Service>, String> {
        Self::with_parts(accounts, limits, sessions, cfg, clock, timing, None, Arc::new(NoLog))
    }

    /// As [`Service::new`], with the revocation journal (PW-30: a restart revokes the tokens of the
    /// sessions it ended) and the access log (PW-47). The wiring always passes both.
    #[allow(clippy::too_many_arguments)]
    pub fn with_parts(
        accounts: Arc<dyn Accounts>,
        limits: crate::public_limits::Config,
        sessions: crate::public_session::Config,
        cfg: Config,
        clock: Arc<dyn Fn() -> u64 + Send + Sync>,
        timing: Arc<dyn Timing>,
        journal: Option<Arc<dyn Journal>>,
        log: Arc<dyn AccessLog>,
    ) -> Result<Arc<Service>, String> {
        Ok(Arc::new(Service {
            accounts,
            limiter: Mutex::new(Limiter::new(limits)?),
            store: Mutex::new(Store::new(sessions)?),
            clock,
            timing,
            cfg: cfg.validated()?,
            in_flight: Arc::new(Mutex::new(BTreeSet::new())),
            revoke_not_before: Mutex::new(0),
            journal,
            log,
        }))
    }

    /// Queues the refresh token of every session a previous run of the node left unrevoked
    /// (sessions are in memory only, so none of them is live): call once at start, before the
    /// listener opens. The queue then retries them like any other.
    pub fn recover_journal(&self) -> usize {
        let Some(journal) = &self.journal else { return 0 };
        let owed: Vec<Tokens> = journal.owed().into_iter().map(|o| Tokens { access: String::new(), refresh: o.refresh }).collect();
        let n = owed.len();
        lock(&self.store).requeue(owed);
        n
    }

    /// One line of the access log (PW-47).
    pub fn log_line(&self, line: &str) {
        self.log.write(self.now(), line);
    }

    /// A line for an admin action taken through the control files (PW-47).
    pub fn log_admin(&self, action: &str, account: &str, detail: &str) {
        self.log_line(&crate::public_log::admin_line(self.now(), action, account, detail));
    }

    /// A refused request of the session layer, for the log.
    pub fn log_refusal(&self, addr: Option<IpAddr>, route: &str, status: u16, account: Option<&str>, reason: &str) {
        self.log_line(&request_line(self.now(), addr, route, status, account, reason));
    }

    /// The limiter, for the listener's other counters (connections, sockets, turns, uploads).
    pub fn limiter(&self) -> MutexGuard<'_, Limiter> {
        lock(&self.limiter)
    }

    pub fn sessions(&self) -> MutexGuard<'_, Store> {
        lock(&self.store)
    }

    fn now(&self) -> u64 {
        (self.clock)()
    }

    /// Revokes the refresh token of every session that ended since the last call. A token whose
    /// revoke fails (or whose request is cancelled before it is confirmed) stays queued and is tried
    /// again after [`REVOKE_RETRY_SECS`]; none is dropped.
    pub async fn flush_revocations(&self) {
        let now = self.now();
        if now < *lock(&self.revoke_not_before) {
            return;
        }
        let mut batch = Batch { store: &self.store, held: lock(&self.store).begin_revocations().into_iter().map(|t| (t, false)).collect() };
        for i in 0..batch.held.len() {
            let tokens = batch.held[i].0.clone();
            if self.accounts.revoke(tokens.clone()).await {
                batch.held[i].1 = true;
                lock(&self.store).confirm_revocation();
                if let Some(j) = &self.journal {
                    j.done(&tokens.refresh);
                }
            } else {
                *lock(&self.revoke_not_before) = self.now().saturating_add(REVOKE_RETRY_SECS);
                break;
            }
        }
    }

    /// Ends every session past a lifetime and revokes their tokens: run it on a timer, so a session
    /// nobody touches is revoked too (PW-30).
    pub async fn sweep(&self) -> usize {
        let n = lock(&self.store).sweep(self.now());
        self.flush_revocations().await;
        n
    }

    /// Ends every internet session of the account (`deny`, an admin's reset): what the admin
    /// commands call in the node's process.
    pub async fn end_account(&self, account: &str) -> usize {
        let n = lock(&self.store).end_account(&name_key(account));
        self.flush_revocations().await;
        n
    }

    /// Ends every internet session of every account and revokes their tokens: `ragon-admin web public
    /// disable` and `/airgapped on` (PW-53, PW-55).
    pub async fn end_all_sessions(&self) -> usize {
        let n = lock(&self.store).end_all();
        self.flush_revocations().await;
        n
    }

    pub async fn end_before_deny(&self, account: &str, generation: u64) -> usize {
        let n = lock(&self.store).end_before_deny(account, generation);
        self.flush_revocations().await;
        n
    }

    /// `ragon-admin web public unlock <user>`.
    pub fn unlock(&self, account: &str) -> bool {
        lock(&self.limiter).unlock(account)
    }

    /// A sign-in from `addr`. The answer and the reason (for the log).
    pub async fn signin(&self, addr: IpAddr, name: &str, password: &str) -> (Reply, Why) {
        let started = self.timing.now_ms();
        let (reply, why) = self.signin_unpadded(addr, name, password).await;
        self.log_line(&signin_line(self.now(), addr, name, why));
        let pad = pad_remaining_ms(self.timing.now_ms().saturating_sub(started), self.cfg.floor_ms);
        if pad > 0 {
            self.timing.sleep_ms(pad).await;
        }
        self.flush_revocations().await;
        (reply, why)
    }

    async fn signin_unpadded(&self, addr: IpAddr, name: &str, password: &str) -> (Reply, Why) {
        let now = self.now();
        let decision = lock(&self.limiter).check_signin(addr, name, now);
        if let Decision::Refuse(r) = decision {
            self.accounts.dummy_grant(password).await;
            return (Reply::failure(r.public_status(), r.public_retry_after()), Why::Refused(r.reason));
        }

        let key = name_key(name);
        let chars = password.chars().count();
        // The guard is taken for every name alike, before the account store is asked, so a name
        // that exists and one that does not behave the same under parallel attempts (PW-44).
        // Held to the end of this function, so the failure below is recorded while it is held.
        let _guard = InFlight::take(&self.in_flight, &key);
        let checked: Result<Standing, Why> = if _guard.is_none() {
            Err(Why::InFlight)
        } else if name.chars().count() > NAME_CHARS || key.is_empty() {
            Err(Why::BadName)
        } else {
            match self.accounts.standing(&key) {
                None => Err(Why::UnknownAccount),
                Some(s) if s.barred => Err(Why::Barred),
                Some(_) if chars < self.cfg.min_password_chars || chars > MAX_PASSWORD_CHARS => Err(Why::PasswordPolicy),
                Some(s) => Ok(s),
            }
        };

        let standing = match checked {
            Ok(ok) => ok,
            Err(why) => {
                self.accounts.dummy_grant(password).await;
                // Counted like a wrong password (PW-44), except a request refused only because the
                // same name is being checked right now: it was not a guess.
                let mut limiter = lock(&self.limiter);
                match why {
                    Why::Barred | Why::PasswordPolicy => {
                        limiter.record_known_failure(addr, name, self.now());
                    }
                    Why::InFlight => (),
                    _ => {
                        limiter.record_failure(addr, name, self.now());
                    }
                }
                return (Reply::failure(401, None), why);
            }
        };

        // Backpressure (PW-30): while revokes pile up unconfirmed, no further grant is asked of
        // the primary, so no refresh token is issued that this node could not revoke. Not a guess,
        // so not counted; the answer is the same 401.
        if lock(&self.store).backlogged() {
            self.accounts.dummy_grant(password).await;
            return (Reply::failure(401, None), Why::RevokeBacklog);
        }

        match self.accounts.grant(&key, password).await {
            Grant::Granted(g) => {
                let refresh = g.tokens.refresh.clone();
                let made = {
                    let mut store = lock(&self.store);
                    // The grant may have been in flight through a deny, allow, or password reset.
                    // Check under the store lock so the sweep cannot run between this check and insertion.
                    if let Some(j) = &self.journal && !j.add(&key, &refresh) {
                        store.requeue(vec![g.tokens]);
                        return (Reply::failure(401, None), Why::Journal);
                    }
                    if self.accounts.standing(&key) != Some(standing) {
                        store.requeue(vec![g.tokens]);
                        return (Reply::failure(401, None), Why::Barred);
                    }
                    store.create(NewSession {
                        account: key.clone(), role: g.role.clone(), tokens: g.tokens,
                        epoch: standing.epoch, deny_generation: standing.deny_generation, must_change: g.must_change,
                    }, self.now())
                };
                let Ok((id, view)) = made else {
                    // The tokens were queued for revocation by the store.
                    return (Reply::failure(401, None), Why::StoreFull);
                };
                let notice = lock(&self.limiter).record_success(addr, name, self.now());
                let mut body = json!({ "username": view.account, "role": view.role, "csrf": view.csrf, "must_change": view.must_change });
                if let Some(n) = notice {
                    body["notice"] = Value::String(n.text());
                }
                (Reply { status: 200, body: body.to_string(), set_cookie: Some(session_cookie(&id)), retry_after: None }, Why::Signed)
            }
            Grant::Denied => {
                lock(&self.limiter).record_known_failure(addr, name, self.now());
                (Reply::failure(401, None), Why::WrongPassword)
            }
            // The primary did not answer. Counted like a wrong password, though it was no guess:
            // not counting it would tell a name that exists (no failures) from one that does not
            // (failures) during every outage (PW-44).
            Grant::Unavailable => {
                lock(&self.limiter).record_known_failure(addr, name, self.now());
                (Reply::failure(401, None), Why::Unavailable)
            }
        }
    }

    /// The live session of the request's cookies, after the standing checks: the account still
    /// exists, is not barred (PW-6) and has the password epoch the session was made under.
    pub async fn session_for(&self, cookie_values: &[String]) -> Option<View> {
        let now = self.now();
        let mut found = None;
        for id in cookie_values {
            found = lock(&self.store).lookup(id, now);
            if found.is_some() {
                break;
            }
        }
        let view = match found {
            Some(v) => match self.accounts.standing(&v.account) {
                Some(s) if !s.barred && s.epoch == v.epoch && s.deny_generation == v.deny_generation => Some(v),
                _ => {
                    lock(&self.store).end(&v.key);
                    lock(&self.limiter).end_session(&v.key);
                    None
                }
            },
            None => None,
        };
        self.flush_revocations().await;
        view
    }

    async fn sign_out(&self, view: &View) {
        lock(&self.store).end(&view.key);
        lock(&self.limiter).end_session(&view.key);
        self.flush_revocations().await;
    }
}

impl crate::public::PublicAuth for Service {
    fn verified_session(&self, request: &Request) -> Option<crate::public::VerifiedSession> {
        let view = &request.extensions().get::<PublicSession>()?.0;
        let store = self.sessions();
        crate::public::VerifiedSession::new(&view.key, store.access_token(&view.key)?).map(|session| session.with_account(&view.account))
    }

    fn session_routes(self: Arc<Self>, protected: Router) -> Router {
        router(self, protected)
    }

    fn caps(self: Arc<Self>) -> Arc<dyn crate::public_relay::Caps> {
        self
    }
}

impl crate::public_relay::Caps for Service {
    fn frame_limit(&self) -> usize {
        usize::try_from(self.limiter().config().ws_frame_max).unwrap_or(usize::MAX)
    }

    fn ws_open(&self, account: &str, id: u64) -> Result<Option<u64>, ()> {
        self.limiter().ws_open(account, id)
    }
    fn ws_close(&self, account: &str, id: u64) {
        self.limiter().ws_close(account, id);
    }
    fn turn_start(&self, account: &str) -> bool {
        self.limiter().turn_start(account)
    }
    fn turn_end(&self, account: &str) {
        self.limiter().turn_end(account);
    }
}

/// The session a request carries, put there by the layer for the handlers behind it.
#[derive(Clone, Debug)]
pub struct PublicSession(pub View);

/// One accepted connection's place in the limiter's counts (PW-46): taken when the connection is
/// accepted, given back when its last handle drops, however it ends.
pub struct ConnGuard {
    service: Arc<Service>,
    addr: IpAddr,
    authenticated: std::sync::atomic::AtomicBool,
}

impl ConnGuard {
    /// The limiter's `conn_open` has said yes for `addr`; the guard returns the place at drop.
    pub fn new(service: Arc<Service>, addr: IpAddr) -> ConnGuard {
        ConnGuard { service, addr, authenticated: std::sync::atomic::AtomicBool::new(false) }
    }

    /// A request on this connection carried a live session: it stops counting against the global
    /// cap of unauthenticated connections (once).
    pub fn authenticated(&self) {
        if !self.authenticated.swap(true, std::sync::atomic::Ordering::SeqCst) {
            lock(&self.service.limiter).conn_authenticated();
        }
    }
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        let was = self.authenticated.load(std::sync::atomic::Ordering::SeqCst);
        lock(&self.service.limiter).conn_close(self.addr, was);
    }
}

/// The connect info of the counted listener: the client the PROXY header named and the
/// connection's guard.
#[derive(Clone)]
pub struct Conn {
    pub client: std::net::SocketAddr,
    pub guard: Arc<ConnGuard>,
}

fn client_addr(request: &Request) -> Option<IpAddr> {
    if let Some(ConnectInfo(c)) = request.extensions().get::<ConnectInfo<Conn>>() {
        return Some(c.client.ip());
    }
    request.extensions().get::<ConnectInfo<ClientAddr>>().map(|ConnectInfo(ClientAddr(a))| a.ip())
}

fn bare(status: StatusCode) -> Response {
    status.into_response()
}

fn json_body(status: StatusCode, value: Value) -> Response {
    let mut r = Response::new(Body::from(value.to_string()));
    *r.status_mut() = status;
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    r
}

/// The `username`, `password` of a sign-in body; anything else is an empty pair, which fails like a
/// wrong password (never a 400: the answer must not tell a malformed request from a wrong one).
async fn read_pair(body: Body, first: &str, second: &str) -> (String, String) {
    let Ok(bytes) = axum::body::to_bytes(body, BODY_MAX).await else { return (String::new(), String::new()) };
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let get = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    (get(first), get(second))
}

async fn login(State(svc): State<Arc<Service>>, request: Request) -> Response {
    if request.method() != Method::POST {
        return bare(StatusCode::UNAUTHORIZED);
    }
    // A request with no client address came from nowhere the route made: refuse it.
    let Some(addr) = client_addr(&request) else { return bare(StatusCode::FORBIDDEN) };
    let (name, password) = read_pair(request.into_body(), "username", "password").await;
    svc.signin(addr, &name, &password).await.0.into_response()
}

/// Whether the request carries the session's token (PW-32).
pub fn csrf_presented(headers: &HeaderMap, expected: &str, upgrade: bool) -> bool {
    if let Some(v) = headers.get_all(CSRF_HEADER).iter().next() {
        let mut all = headers.get_all(CSRF_HEADER).iter();
        all.next();
        return all.next().is_none() && v.to_str().is_ok_and(|v| same_secret(v, expected));
    }
    if !upgrade {
        return false;
    }
    headers
        .get_all(header::SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .filter_map(|p| p.strip_prefix(CSRF_SUBPROTOCOL))
        .any(|t| same_secret(t, expected))
}

async fn session_layer(State(svc): State<Arc<Service>>, mut request: Request, next: Next) -> Response {
    let ids: Vec<String> = request
        .headers()
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|h| cookies(Some(h), SESSION_COOKIE).map(str::to_string).collect::<Vec<_>>())
        .collect();
    // No session, no answer but 401 and no body: nothing is learned before sign-in (PW-34).
    let Some(view) = svc.session_for(&ids).await else {
        // A person opening the address in a browser gets the sign-in page; nothing else is told.
        if request.method() == Method::GET && request.uri().path() == "/" {
            let mut r = bare(StatusCode::SEE_OTHER);
            r.headers_mut().insert(header::LOCATION, HeaderValue::from_static("/signin"));
            return r;
        }
        return bare(StatusCode::UNAUTHORIZED);
    };

    let addr = client_addr(&request);
    let route = request.uri().path().to_string();
    if view.must_change && !MUST_CHANGE_PATHS.contains(&route.as_str()) {
        svc.log_refusal(addr, &route, 403, Some(&view.account), "password_change_required");
        return json_body(StatusCode::FORBIDDEN, json!({ "error": "password_change_required" }));
    }
    let upgrade = request.headers().contains_key(header::UPGRADE);
    let changes_state = !matches!(*request.method(), Method::GET | Method::HEAD);
    if (changes_state || upgrade) && !csrf_presented(request.headers(), &view.csrf, upgrade) {
        svc.log_refusal(addr, &route, 403, Some(&view.account), "csrf");
        return bare(StatusCode::FORBIDDEN);
    }
    let allowed = {
        let now = svc.now();
        lock(&svc.limiter).api_request(&view.key, now)
    };
    if !allowed {
        svc.log_refusal(addr, &route, 429, Some(&view.account), "api_rate");
        return bare(StatusCode::TOO_MANY_REQUESTS);
    }
    if let Some(ConnectInfo(c)) = request.extensions().get::<ConnectInfo<Conn>>() {
        c.guard.authenticated();
    }
    request.extensions_mut().insert(PublicSession(view));
    next.run(request).await
}

async fn csrf_value(axum::Extension(PublicSession(view)): axum::Extension<PublicSession>) -> Response {
    json_body(StatusCode::OK, json!({ "csrf": view.csrf }))
}

async fn logout(State(svc): State<Arc<Service>>, axum::Extension(PublicSession(view)): axum::Extension<PublicSession>) -> Response {
    svc.sign_out(&view).await;
    let mut r = json_body(StatusCode::OK, json!({}));
    r.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&clearing_cookie()).expect("static cookie"));
    r
}

async fn list_sessions(State(svc): State<Arc<Service>>, axum::Extension(PublicSession(view)): axum::Extension<PublicSession>) -> Response {
    let now = svc.now();
    let rows: Vec<Value> = lock(&svc.store)
        .list(&view.account, now)
        .into_iter()
        .map(|s| json!({ "handle": s.handle, "created": s.created, "last_seen": s.last_seen, "method": s.method, "current": s.key == view.key }))
        .collect();
    json_body(StatusCode::OK, json!({ "sessions": rows }))
}

async fn end_session(
    State(svc): State<Arc<Service>>,
    axum::Extension(PublicSession(view)): axum::Extension<PublicSession>,
    Path(handle): Path<String>,
) -> Response {
    let ended = lock(&svc.store).end_handle(&view.account, &handle);
    svc.flush_revocations().await;
    if !ended {
        return bare(StatusCode::NOT_FOUND);
    }
    let mut r = json_body(StatusCode::OK, json!({}));
    if handle == view.handle {
        r.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&clearing_cookie()).expect("static cookie"));
    }
    r
}

/// Password change from the internet (PW-4): the same minimum, the same failure counters, and every
/// internet session of the account ends, this one too: the person signs in again.
async fn change_password(
    State(svc): State<Arc<Service>>,
    axum::Extension(PublicSession(view)): axum::Extension<PublicSession>,
    request: Request,
) -> Response {
    let Some(addr) = client_addr(&request) else { return bare(StatusCode::FORBIDDEN) };
    let (old, new) = read_pair(request.into_body(), "old", "new").await;
    let n = new.chars().count();
    if n < svc.cfg.min_password_chars || n > MAX_PASSWORD_CHARS {
        return json_body(StatusCode::BAD_REQUEST, json!({ "error": "password_too_short", "min_chars": svc.cfg.min_password_chars }));
    }
    // The same per-account guard as the sign-in holds: the failure budget is read, spent and
    // recorded under it, so overlapping attempts cannot share one remaining failure. Held to the
    // end of this function. Fail closed: refused when the account is being checked right now.
    let Some(_guard) = InFlight::take(&svc.in_flight, &view.account) else {
        let mut resp = json_body(StatusCode::TOO_MANY_REQUESTS, json!({ "error": "refused" }));
        resp.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(1u64));
        return resp;
    };
    let now = svc.now();
    if let Decision::Refuse(r) = lock(&svc.limiter).check_signin(addr, &view.account, now) {
        let mut resp = json_body(StatusCode::from_u16(r.public_status()).unwrap_or(StatusCode::TOO_MANY_REQUESTS), json!({ "error": "refused" }));
        if let Some(s) = r.public_retry_after() {
            resp.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(s));
        }
        return resp;
    }
    if !svc.accounts.change_password(&view.account, &old, &new).await {
        lock(&svc.limiter).record_known_failure(addr, &view.account, svc.now());
        return json_body(StatusCode::FORBIDDEN, json!({ "error": "wrong_password" }));
    }
    lock(&svc.limiter).record_success(addr, &view.account, svc.now());
    lock(&svc.store).end_account(&view.account);
    svc.flush_revocations().await;
    let mut r = json_body(StatusCode::OK, json!({ "signed_out": true }));
    r.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&clearing_cookie()).expect("static cookie"));
    r
}

/// A page or script of the sign-in and sessions pages: fixed bytes, never cached, same origin only.
fn asset(content_type: &'static str, body: &'static str) -> Response {
    let mut r = Response::new(Body::from(body));
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

async fn signin_page() -> Response {
    asset("text/html; charset=utf-8", crate::assets::PUBLIC_SIGNIN_HTML)
}
async fn signin_js() -> Response {
    asset("text/javascript; charset=utf-8", crate::assets::PUBLIC_SIGNIN_JS)
}
async fn public_css() -> Response {
    asset("text/css; charset=utf-8", crate::assets::PUBLIC_CSS)
}
async fn sessions_page() -> Response {
    asset("text/html; charset=utf-8", crate::assets::PUBLIC_SESSIONS_HTML)
}
async fn sessions_js() -> Response {
    asset("text/javascript; charset=utf-8", crate::assets::PUBLIC_SESSIONS_JS)
}

/// Enforce the configured limit on the bytes received, including requests without Content-Length.
async fn body_size(State(svc): State<Arc<Service>>, request: Request, next: Next) -> Response {
    let (limit, seconds) = {
        let limiter = svc.limiter();
        (limiter.config().body_max, limiter.config().body_secs)
    };
    let addr = client_addr(&request);
    let (parts, body) = request.into_parts();
    let declared = parts.headers.get(axum::http::header::CONTENT_LENGTH);
    if declared.is_none_or(|h| h.to_str().ok().and_then(|n| n.parse::<u64>().ok()).is_some_and(|n| n <= limit)) {
        let read = axum::body::to_bytes(body, usize::try_from(limit).unwrap_or(usize::MAX));
        match tokio::time::timeout(std::time::Duration::from_secs(seconds), read).await {
            Ok(Ok(bytes)) => return next.run(Request::from_parts(parts, axum::body::Body::from(bytes))).await,
            Err(_) => {
                svc.log_refusal(addr, parts.uri.path(), 408, None, "body_timeout");
                return bare(StatusCode::REQUEST_TIMEOUT);
            }
            Ok(Err(_)) => {}
        }
    }
    svc.log_refusal(addr, parts.uri.path(), 413, None, "body_too_large");
    bare(StatusCode::PAYLOAD_TOO_LARGE)
}

/// The inner router of `public::public_router`: `POST /auth/login` is open, everything else needs a
/// session, and `protected` (the pages and the API, later rows) is reached only through one.
pub fn router(service: Arc<Service>, protected: Router) -> Router {
    let open = Router::new()
        .route("/auth/login", any(login))
        .route("/signin", get(signin_page))
        .route("/signin.js", get(signin_js))
        .route("/signin.css", get(public_css))
        .layer(axum::middleware::from_fn_with_state(service.clone(), body_size))
        .with_state(service.clone());
    let session = Router::new()
        .route("/auth/csrf", get(csrf_value))
        .route("/auth/logout", post(logout))
        .route("/auth/sessions", get(list_sessions))
        .route("/auth/sessions/{handle}", delete(end_session))
        .route("/auth/password", post(change_password))
        .route("/settings/sessions", get(sessions_page))
        .route("/settings/sessions.js", get(sessions_js))
        .with_state(service.clone())
        // `protected` is the fallback: this router's own pages (`/signin`, the sessions page) win over
        // a same-named path of the shared application instead of overlapping with it.
        .fallback_service(protected)
        .layer(axum::middleware::from_fn_with_state(service.clone(), body_size))
        .layer(axum::middleware::from_fn_with_state(service, session_layer));
    open.merge(session)
}
