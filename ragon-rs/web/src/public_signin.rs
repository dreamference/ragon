//! Internet sign-in of the public listener (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §2, §6, §8: PW-4,
//! PW-5, PW-6, PW-28 to PW-32, PW-34, PW-43, PW-44).
//!
//! `Service` owns the limiter (`public_limits.rs`, row PW7), the session store (`public_session.rs`)
//! and the seams to everything outside this crate's pure code: the primary's accounts (`Accounts`),
//! the clock (whole seconds) and the pause used to even out answer times (`Timing`). Nothing here
//! opens a socket or starts a process; the tests drive it with stand-ins, and the live account store
//! is `public_front::LiveAccounts`. A live session is also asked of the primary on every request
//! (PW-31, "at once"): a reset, a password change or a revoke there ends it here before the request
//! is dispatched. An open WebSocket of a session (`open_socket`) is checked the same way before each
//! message it dispatches and at least every [`UPSTREAM_CHECK_SECS`] while idle, and closes when the
//! session ends here (sign-out, a lifetime, a password change, `deny`, a removal at the primary).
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

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::body::HttpBody as _;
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
use futures::StreamExt as _;
use futures::future::BoxFuture;
use serde_json::Value;
use serde_json::json;

use crate::auth::cookies;
use crate::auth::same_secret;
use crate::public::ClientAddr;
use crate::public::PublicSocket;
use crate::public::TurnSlots;
use crate::public_limits::Decision;
use crate::public_limits::Limiter;
use crate::public_limits::NAME_CHARS;
use crate::public_limits::Reason;
use crate::public_limits::Size;
use crate::public_limits::name_key;
use crate::public_limits::pad_remaining_ms;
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
    /// The password was right, but this listener refuses the account (another account than the one
    /// it serves): answered like `Denied`, and the tokens the primary issued are queued for revoke
    /// like an ended session's, so a failed revoke is retried (PW-30).
    Refused(Tokens),
}

/// What the primary says of a live session's tokens (PW-31): a reset, a password change, a removal
/// or a revoke at the primary ends the internet session.
pub enum Upstream {
    Alive,
    /// The access token had run out and the refresh token was exchanged: keep the new set.
    Renewed(Tokens),
    /// The primary ended the session: end it here.
    Ended,
    /// The primary could not be asked: refuse the request, keep the session (fail closed).
    Unknown,
}

/// The outcome of a password change, with any token set it left behind for revoke.
pub struct PasswordChange {
    pub changed: bool,
    /// A token set issued along the way that the listener must revoke (tracked, retried).
    pub leftover: Option<Tokens>,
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
}

/// The primary's account store as the listener needs it (`public_front::LiveAccounts` is the live one).
pub trait Accounts: Send + Sync + 'static {
    /// None: no such account, a service account, or the store cannot say (fail closed).
    fn standing(&self, account: &str) -> Option<Standing>;
    /// The password grant of AUTH §5.4 for the canonical name, counted at the primary against the
    /// internet client's address `addr` (its persistent limits, PW-43), never as the node itself.
    fn grant<'a>(&'a self, addr: IpAddr, account: &'a str, password: &'a str) -> BoxFuture<'a, Grant>;
    /// The same work as `grant` against a dummy record, whose answer is discarded.
    fn dummy_grant<'a>(&'a self, password: &'a str) -> BoxFuture<'a, ()>;
    /// Changes the password after checking the old one; false when refused. The store enforces
    /// nothing about length: the listener does (PW-4).
    fn change_password<'a>(&'a self, addr: IpAddr, account: &'a str, old: &'a str, new: &'a str) -> BoxFuture<'a, PasswordChange>;
    /// Revokes a refresh token at the primary (PW-30). False when it could not be done: the token
    /// stays queued and is tried again (the primary being down must not leave it live unrecorded).
    fn revoke<'a>(&'a self, tokens: Tokens) -> BoxFuture<'a, bool>;
    /// Whether the primary still holds the session of `tokens` (PW-31). Asked for every request of
    /// the session and every [`UPSTREAM_CHECK_SECS`] for each of its idle sockets, one check at a time.
    fn check<'a>(&'a self, tokens: &'a Tokens) -> BoxFuture<'a, Upstream>;
}

/// How often an idle WebSocket of an internet session is checked (standing, lifetimes, the
/// primary): a password change, a reset, a removal or a revoke at the primary, or a `deny`, closes
/// it within this many seconds. A request, and a message on the socket, is checked at once.
pub const UPSTREAM_CHECK_SECS: u64 = 5;
/// The longest a sign-in or password-change body may take to arrive (Codex review 5).
pub const LOGIN_BODY_SECS: u64 = 10;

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

#[derive(Clone, Debug)]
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

/// The routes whose body is a file (§8, "Upload").
const UPLOAD_PATHS: [&str; 3] = ["/api/upload", "/api/projects/file", "/api/transcribe"];

pub struct Service {
    accounts: Arc<dyn Accounts>,
    limiter: Mutex<Limiter>,
    store: Mutex<Store>,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    timing: Arc<dyn Timing>,
    cfg: Config,
    in_flight: Arc<Mutex<BTreeSet<String>>>,
    revoke_not_before: Mutex<u64>,
    /// One upstream check at a time: a refresh rotates the token, so two at once would spend it.
    upstream: tokio::sync::Mutex<()>,
    /// The open WebSockets of internet sessions, by socket id: told to close when their session
    /// ends here or their account opens one too many.
    sockets: Mutex<BTreeMap<u64, OpenSocket>>,
    next_socket: AtomicU64,
    /// The threads each account (`name_key`) holds a running turn in ([`TurnSlots`]), and since when
    /// the app-server can be asked about it. The count itself is the limiter's.
    turns: Mutex<BTreeMap<(String, String), u64>>,
    /// How often an idle socket is checked, in milliseconds ([`UPSTREAM_CHECK_SECS`]).
    socket_check_ms: AtomicU64,
}

struct OpenSocket {
    key: String,
    close: Arc<tokio::sync::Notify>,
}

/// One socket's place in its account's count and in the table of open sockets; freed when the
/// socket's hold is dropped, however the socket ends.
struct SocketLease {
    svc: Arc<Service>,
    id: u64,
    account: String,
}

/// A socket's watch task, stopped with the socket.
struct Watch(tokio::task::JoinHandle<()>);

impl Drop for Watch {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Drop for SocketLease {
    fn drop(&mut self) {
        lock(&self.svc.limiter).ws_close(&self.account, self.id);
        lock(&self.svc.sockets).remove(&self.id);
    }
}

/// How long a turn's request may go unanswered before the app-server is asked whether the turn runs:
/// asked at once, it could say no about a turn that is about to start.
const TURN_ANSWER_SECS: u64 = 10;

struct AccountTurns {
    svc: Arc<Service>,
    account: String,
}

impl AccountTurns {
    fn key(&self, thread: &str) -> (String, String) {
        (name_key(&self.account), thread.to_string())
    }
}

impl TurnSlots for AccountTurns {
    fn hold(&self, thread: &str) -> Option<bool> {
        let ask_from = self.svc.now().saturating_add(TURN_ANSWER_SECS);
        let mut turns = lock(&self.svc.turns);
        match turns.entry(self.key(thread)) {
            std::collections::btree_map::Entry::Occupied(_) => Some(false),
            std::collections::btree_map::Entry::Vacant(place) => {
                lock(&self.svc.limiter).turn_start(&self.account).then(|| {
                    place.insert(ask_from);
                    true
                })
            }
        }
    }

    fn release(&self, thread: &str) {
        if lock(&self.svc.turns).remove(&self.key(thread)).is_some() {
            lock(&self.svc.limiter).turn_end(&self.account);
        }
    }

    fn settle(&self, thread: &str) {
        if let Some(ask_from) = lock(&self.svc.turns).get_mut(&self.key(thread)) {
            *ask_from = 0;
        }
    }

    fn rename(&self, from: &str, thread: &str) {
        let mut turns = lock(&self.svc.turns);
        if turns.remove(&self.key(from)).is_some() && turns.insert(self.key(thread), 0).is_some() {
            lock(&self.svc.limiter).turn_end(&self.account);
        }
    }

    fn askable(&self) -> Vec<String> {
        let (account, now) = (name_key(&self.account), self.svc.now());
        lock(&self.svc.turns).iter().filter(|((of, _), ask_from)| *of == account && **ask_from <= now).map(|((_, thread), _)| thread.clone()).collect()
    }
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
        Ok(Arc::new(Service {
            accounts,
            limiter: Mutex::new(Limiter::new(limits)?),
            store: Mutex::new(Store::new(sessions)?),
            clock,
            timing,
            cfg: cfg.validated()?,
            in_flight: Arc::new(Mutex::new(BTreeSet::new())),
            revoke_not_before: Mutex::new(0),
            upstream: tokio::sync::Mutex::new(()),
            sockets: Mutex::new(BTreeMap::new()),
            next_socket: AtomicU64::new(1),
            turns: Mutex::new(BTreeMap::new()),
            socket_check_ms: AtomicU64::new(UPSTREAM_CHECK_SECS * 1000),
        }))
    }

    /// Sets how often an idle socket is checked (the tests shorten it); at least 10 ms.
    pub fn set_socket_check_ms(&self, ms: u64) {
        self.socket_check_ms.store(ms.max(10), Ordering::Relaxed);
    }

    /// How many internet-session sockets are open.
    pub fn open_sockets(&self) -> usize {
        lock(&self.sockets).len()
    }

    /// The hold on a new WebSocket of `view`'s session (PW-30, PW-31, §8): the public message
    /// limit, the check before each message, and the end. Counted against the account's sockets:
    /// past `ws_per_account` the oldest is told to close. None when the table of accounts is full.
    pub fn open_socket(self: &Arc<Self>, view: &View) -> Option<PublicSocket> {
        let id = self.next_socket.fetch_add(1, Ordering::Relaxed);
        let (evict, message_max) = {
            let mut limiter = lock(&self.limiter);
            (limiter.ws_open(&view.account, id).ok()?, usize::try_from(limiter.config().ws_frame_max).unwrap_or(usize::MAX))
        };
        let lease = SocketLease { svc: self.clone(), id, account: view.account.clone() };
        let close = Arc::new(tokio::sync::Notify::new());
        {
            let mut open = lock(&self.sockets);
            open.insert(id, OpenSocket { key: view.key.clone(), close: close.clone() });
            if let Some(oldest) = evict.and_then(|oldest| open.remove(&oldest)) {
                oldest.close.notify_one();
            }
        }
        let check = {
            let (svc, key) = (self.clone(), view.key.clone());
            Arc::new(move || {
                let (svc, key) = (svc.clone(), key.clone());
                Box::pin(async move { lock(&svc.sockets).contains_key(&id) && svc.socket_alive(&key).await }) as BoxFuture<'static, bool>
            })
        };
        // The watch runs as a task of its own: polled only by the relay, a check suspended while
        // the relay awaits something else would hold the upstream lock that the relay's own check
        // (and every request) waits for.
        let (svc, key) = (self.clone(), view.key.clone());
        let watch = Watch(tokio::spawn(async move {
            loop {
                // Checked at once too: the session may have ended between the upgrade and now.
                if !svc.socket_alive(&key).await {
                    return;
                }
                let every = Duration::from_millis(svc.socket_check_ms.load(Ordering::Relaxed));
                tokio::select! {
                    _ = close.notified() => return,
                    _ = tokio::time::sleep(every) => {}
                }
            }
        }));
        let ended = Box::pin(async move {
            let _lease = lease;
            let mut watch = watch;
            let _ = (&mut watch.0).await;
        });
        let session_gone = {
            let (svc, key) = (self.clone(), view.key.clone());
            Arc::new(move || !lock(&svc.store).has(&key))
        };
        let turns = Arc::new(AccountTurns { svc: self.clone(), account: view.account.clone() });
        Some(PublicSocket { message_max, check, ended, session_gone, turns })
    }

    /// Whether a socket's session is still live: in the store within both lifetimes (its idle time
    /// is not restarted by the socket), standing, and held by the primary. Fails closed: a primary
    /// that cannot be asked closes the socket (the browser can open it again).
    async fn socket_alive(&self, key: &str) -> bool {
        let now = self.now();
        let found = lock(&self.store).live(key, now);
        let alive = match found {
            Some(v) => self.checked(v).await.is_some(),
            None => false,
        };
        self.flush_revocations().await;
        alive
    }

    /// Tells every open socket whose session is no longer in the store to close.
    fn close_ended_sockets(&self) {
        let store = lock(&self.store);
        lock(&self.sockets).retain(|_, s| {
            let live = store.has(&s.key);
            if !live {
                s.close.notify_one();
            }
            live
        });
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
        // Every way a session ends here is followed by this call: its sockets close with it.
        self.close_ended_sockets();
        let now = self.now();
        if now < *lock(&self.revoke_not_before) {
            return;
        }
        let mut batch = Batch { store: &self.store, held: lock(&self.store).begin_revocations().into_iter().map(|t| (t, false)).collect() };
        for i in 0..batch.held.len() {
            let tokens = batch.held[i].0.clone();
            if self.accounts.revoke(tokens).await {
                batch.held[i].1 = true;
                lock(&self.store).confirm_revocation();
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

    /// `ragon-admin web public unlock <user>`.
    pub fn unlock(&self, account: &str) -> bool {
        lock(&self.limiter).unlock(account)
    }

    /// A sign-in from `addr`. The answer and the reason (for the log).
    pub async fn signin(&self, addr: IpAddr, name: &str, password: &str) -> (Reply, Why) {
        let started = self.timing.now_ms();
        let (reply, why) = self.signin_unpadded(addr, name, password).await;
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
                if why != Why::InFlight {
                    lock(&self.limiter).record_failure(addr, name, self.now());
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

        match self.accounts.grant(addr, &key, password).await {
            Grant::Granted(g) => {
                let made = lock(&self.store).create(
                    NewSession { account: key.clone(), role: g.role.clone(), tokens: g.tokens, epoch: standing.epoch, must_change: g.must_change },
                    self.now(),
                );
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
                lock(&self.limiter).record_failure(addr, name, self.now());
                (Reply::failure(401, None), Why::WrongPassword)
            }
            Grant::Refused(tokens) => {
                // Revoked before the answer is padded, so its time hides under the floor like the
                // rest of the grant (PW-44); a failed revoke stays queued and is retried.
                lock(&self.store).requeue(vec![tokens]);
                self.flush_revocations().await;
                lock(&self.limiter).record_failure(addr, name, self.now());
                (Reply::failure(401, None), Why::WrongPassword)
            }
            // The primary did not answer. Counted like a wrong password, though it was no guess:
            // not counting it would tell a name that exists (no failures) from one that does not
            // (failures) during every outage (PW-44).
            Grant::Unavailable => {
                lock(&self.limiter).record_failure(addr, name, self.now());
                (Reply::failure(401, None), Why::Unavailable)
            }
        }
    }

    /// The live session of the request's cookies, after the standing checks: the account still
    /// exists, is not barred (PW-6) and has the password epoch the session was made under. A
    /// request that carries two different valid sessions gets neither: which person it speaks for
    /// cannot be told. The idle time restarts only for the session that is let in.
    pub async fn session_for(&self, cookie_values: &[String]) -> Option<View> {
        let now = self.now();
        let mut valid: Vec<View> = Vec::new();
        for id in cookie_values {
            let Some(found) = lock(&self.store).peek(id, now) else { continue };
            if valid.iter().all(|known| known.key != found.key) {
                valid.extend(self.standing(found));
            }
        }
        let only = if valid.len() == 1 { valid.pop() } else { None };
        let view = match only {
            Some(v) => match self.upstream_check(v).await {
                Some(v) => lock(&self.store).touch(&v.key, self.now()),
                None => None,
            },
            None => None,
        };
        self.flush_revocations().await;
        view
    }

    /// The session after the standing checks and the primary's.
    async fn checked(&self, v: View) -> Option<View> {
        match self.standing(v) {
            Some(v) => self.upstream_check(v).await,
            None => None,
        }
    }

    /// The session if its account still has the standing it was made under; ended here when the
    /// account is barred, re-keyed or gone.
    fn standing(&self, v: View) -> Option<View> {
        match self.accounts.standing(&v.account) {
            Some(s) if !s.barred && s.epoch == v.epoch => Some(v),
            _ => {
                lock(&self.store).end(&v.key);
                lock(&self.limiter).end_session(&v.key);
                None
            }
        }
    }

    /// The session if the primary still holds it (PW-31), asked every time with no cached answer,
    /// so a password change, a reset or a removal there refuses the very next request; ended here
    /// when the primary ended it, refused (not ended) when the primary cannot be asked.
    async fn upstream_check(&self, v: View) -> Option<View> {
        let _one = self.upstream.lock().await;
        // Read under the lock: the check before this one may have rotated the tokens.
        let tokens = lock(&self.store).tokens(&v.key)?;
        match self.accounts.check(&tokens).await {
            Upstream::Alive => {
                lock(&self.store).upstream_seen(&v.key, self.now(), None);
                Some(v)
            }
            Upstream::Renewed(t) => {
                lock(&self.store).upstream_seen(&v.key, self.now(), Some(t));
                Some(v)
            }
            Upstream::Ended => {
                lock(&self.store).end(&v.key);
                lock(&self.limiter).end_session(&v.key);
                None
            }
            Upstream::Unknown => None,
        }
    }

    async fn sign_out(&self, view: &View) {
        lock(&self.store).end(&view.key);
        lock(&self.limiter).end_session(&view.key);
        self.flush_revocations().await;
    }
}

/// The session a request carries, put there by the layer for the handlers behind it.
#[derive(Clone, Debug)]
pub struct PublicSession(pub View);

fn client_addr(request: &Request) -> Option<IpAddr> {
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
    let read = tokio::time::timeout(std::time::Duration::from_secs(LOGIN_BODY_SECS), axum::body::to_bytes(body, BODY_MAX));
    let Ok(Ok(bytes)) = read.await else { return (String::new(), String::new()) };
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
    // An address the limiter already refuses is answered before its body is read (Codex review 5).
    let refused = lock(&svc.limiter).address_refused(addr, svc.now());
    if let Some(r) = refused {
        return Reply::failure(r.public_status(), r.public_retry_after()).into_response();
    }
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

/// §8's sizes for a signed-in request: an upload within one file's size and the account's day, any
/// other body within `body_max`. Under `/forge/` a form with files (an attachment) is an upload, JSON
/// is held to `body_max`, and git's own data is not cut. A body that declares no length is read up to
/// its limit before it goes on.
async fn within_size(svc: &Service, account: &str, request: Request) -> Result<Request, Response> {
    if request.body().is_end_stream() {
        return Ok(request);
    }
    let path = request.uri().path();
    let forge = path.starts_with("/forge/");
    let media = request.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default().to_ascii_lowercase();
    let upload = UPLOAD_PATHS.contains(&path) || (forge && media.trim_start().starts_with("multipart/"));
    if forge && !upload && !media.contains("json") {
        return Ok(request);
    }
    let charge = |len: u64| {
        let now = svc.now();
        let mut limiter = lock(&svc.limiter);
        let size = if upload { limiter.upload(account, len, now) } else { limiter.check_body(len) };
        if size == Size::Ok { Ok(()) } else { Err(bare(StatusCode::PAYLOAD_TOO_LARGE)) }
    };
    let declared = request.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| crate::ascii_uint::<u64>(v));
    if let Some(len) = declared {
        charge(len)?;
        return Ok(request);
    }
    let max = {
        let limiter = lock(&svc.limiter);
        if upload { limiter.config().upload_file_max } else { limiter.config().body_max }
    };
    let (parts, body) = request.into_parts();
    let mut stream = body.into_data_stream();
    let mut read = Vec::new();
    while let Some(piece) = stream.next().await {
        let piece = piece.map_err(|_| bare(StatusCode::BAD_REQUEST))?;
        if (read.len() + piece.len()) as u64 > max {
            return Err(bare(StatusCode::PAYLOAD_TOO_LARGE));
        }
        read.extend_from_slice(&piece);
    }
    charge(read.len() as u64)?;
    Ok(Request::from_parts(parts, Body::from(read)))
}

async fn session_layer(State(svc): State<Arc<Service>>, request: Request, next: Next) -> Response {
    let ids: Vec<String> = request
        .headers()
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|h| cookies(Some(h), SESSION_COOKIE).map(str::to_string).collect::<Vec<_>>())
        .collect();
    // No session, no answer but 401 and no body: nothing is learned before sign-in (PW-34). The one
    // exception is the address itself, which sends a person to the sign-in page.
    let Some(view) = svc.session_for(&ids).await else {
        if request.method() == Method::GET && request.uri().path() == "/" {
            return (StatusCode::SEE_OTHER, [(header::LOCATION, SIGNIN_PAGE), (header::CACHE_CONTROL, "no-store")]).into_response();
        }
        return bare(StatusCode::UNAUTHORIZED);
    };

    if view.must_change && !MUST_CHANGE_PATHS.contains(&request.uri().path()) {
        return json_body(StatusCode::FORBIDDEN, json!({ "error": "password_change_required" }));
    }
    let upgrade = request.headers().contains_key(header::UPGRADE);
    let changes_state = !matches!(*request.method(), Method::GET | Method::HEAD);
    if (changes_state || upgrade) && !csrf_presented(request.headers(), &view.csrf, upgrade) {
        return bare(StatusCode::FORBIDDEN);
    }
    let allowed = {
        let now = svc.now();
        lock(&svc.limiter).api_request(&view.key, now)
    };
    if !allowed {
        return bare(StatusCode::TOO_MANY_REQUESTS);
    }
    let mut request = match within_size(&svc, &view.account, request).await {
        Ok(request) => request,
        Err(refused) => return refused,
    };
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
    let outcome = svc.accounts.change_password(addr, &view.account, &old, &new).await;
    if let Some(tokens) = outcome.leftover {
        lock(&svc.store).requeue(vec![tokens]);
    }
    if !outcome.changed {
        lock(&svc.limiter).record_failure(addr, &view.account, svc.now());
        svc.flush_revocations().await;
        return json_body(StatusCode::FORBIDDEN, json!({ "error": "wrong_password" }));
    }
    lock(&svc.limiter).record_success(addr, &view.account, svc.now());
    lock(&svc.store).end_account(&view.account);
    svc.flush_revocations().await;
    let mut r = json_body(StatusCode::OK, json!({ "signed_out": true }));
    r.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&clearing_cookie()).expect("static cookie"));
    r
}

/// The sign-in page: open, and it names nothing of the node (PW-34).
pub const SIGNIN_PAGE: &str = "/auth/signin";
/// The open routes, all of them: the page, its script and style, and the sign-in itself.
pub const OPEN_PATHS: [&str; 4] = [SIGNIN_PAGE, "/auth/signin.js", "/auth/signin.css", "/auth/login"];
const SIGNIN_HTML: &str = include_str!("../static/public-signin.html");
const SIGNOUT_HTML: &str = include_str!("../static/public-signout.html");
const SIGNIN_JS: &str = include_str!("../static/public-signin.js");
const SIGNIN_CSS: &str = include_str!("../static/public-signin.css");

fn page(content_type: &'static str, body: &'static str) -> Response {
    (StatusCode::OK, [(header::CONTENT_TYPE, content_type), (header::CACHE_CONTROL, "no-store")], body).into_response()
}

async fn signin_page() -> Response {
    page("text/html; charset=utf-8", SIGNIN_HTML)
}

async fn signout_page() -> Response {
    page("text/html; charset=utf-8", SIGNOUT_HTML)
}

async fn signin_js() -> Response {
    page("text/javascript; charset=utf-8", SIGNIN_JS)
}

async fn signin_css() -> Response {
    page("text/css; charset=utf-8", SIGNIN_CSS)
}

/// The inner router of `public::public_router`: the sign-in page with its script and style and
/// `POST /auth/login` are open (`OPEN_PATHS`), everything else needs a session, and `protected`
/// (the pages and the API) is reached only through one. Without a session, `GET /` is sent to the
/// sign-in page and every other route answers 401 with no body.
pub fn router(service: Arc<Service>, protected: Router) -> Router {
    let open = Router::new()
        .route("/auth/login", any(login))
        .route(SIGNIN_PAGE, get(signin_page))
        .route("/auth/signin.js", get(signin_js))
        .route("/auth/signin.css", get(signin_css))
        .with_state(service.clone());
    let session = Router::new()
        .route("/auth/signout", get(signout_page))
        .route("/auth/csrf", get(csrf_value))
        .route("/auth/logout", post(logout))
        .route("/auth/sessions", get(list_sessions))
        .route("/auth/sessions/{handle}", delete(end_session))
        .route("/auth/password", post(change_password))
        .with_state(service.clone())
        .merge(protected)
        .layer(axum::middleware::from_fn_with_state(service, session_layer));
    open.merge(session)
}

#[cfg(test)]
mod csrf_tests {
    use super::*;

    fn with(name: &'static str, values: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append(name, HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    #[test]
    fn the_csrf_header_must_carry_the_token_exactly_once() {
        assert!(csrf_presented(&with(CSRF_HEADER, &["tok"]), "tok", false));
        assert!(!csrf_presented(&with(CSRF_HEADER, &["other"]), "tok", false));
        assert!(!csrf_presented(&with(CSRF_HEADER, &["tok", "tok"]), "tok", false));
        assert!(!csrf_presented(&HeaderMap::new(), "tok", false));
    }

    #[test]
    fn a_wrong_header_is_not_rescued_by_a_matching_subprotocol() {
        let mut headers = with(CSRF_HEADER, &["wrong"]);
        headers.append(header::SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_str("ragon-csrf.tok").unwrap());
        assert!(!csrf_presented(&headers, "tok", true));
    }

    #[test]
    fn an_upgrade_may_present_the_token_as_a_subprotocol_only_when_it_is_one() {
        let headers = with("sec-websocket-protocol", &["json, ragon-csrf.tok"]);
        assert!(csrf_presented(&headers, "tok", true));
        // A plain request never takes the subprotocol route.
        assert!(!csrf_presented(&headers, "tok", false));
        assert!(!csrf_presented(&with("sec-websocket-protocol", &["json, ragon-csrf.nope"]), "tok", true));
        assert!(!csrf_presented(&with("sec-websocket-protocol", &["tok"]), "tok", true));
    }
}
