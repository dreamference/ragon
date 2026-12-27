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
//! Sessions are in memory only: a restart ends every session and clears every lockout. The refresh
//! tokens alone are kept on disk until the primary has revoked them (`public_journal.rs`, PW-30).

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::net::IpAddr;
use std::path::Path as FsPath;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::task::Context;
use std::task::Poll;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::body::HttpBody;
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
use crate::auth::sha256_hex;
use crate::public_journal::Journal;
use crate::public_log::AccessLog;
use crate::public::ClientAddr;
use crate::public::Place;
use crate::public::PublicSocket;
use crate::public::TurnSlots;
use crate::public_limits::Decision;
use crate::public_limits::Limiter;
use crate::public_limits::NAME_CHARS;
use crate::public_limits::Reason;
use crate::public_limits::Size;
use crate::public_limits::Uploads;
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

/// The folder of pending `unlock` requests beside the journal (`PublicWebStore.request_unlock`).
pub const UNLOCKS: &str = "unlock";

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
    /// The tokens not yet revoked, on disk (PW-30); unset where nothing of the node is kept (tests).
    journal: std::sync::OnceLock<Journal>,
    /// Where `ragon-admin web public unlock` leaves its requests (PW-53).
    unlocks: std::sync::OnceLock<PathBuf>,
    /// The access log (PW-47).
    log: std::sync::OnceLock<AccessLog>,
    revoke_not_before: Mutex<u64>,
    /// One upstream check at a time: a refresh rotates the token, so two at once would spend it.
    upstream: tokio::sync::Mutex<()>,
    /// The open WebSockets of internet sessions, by socket id: told to close when their session
    /// ends here or their account opens one too many.
    sockets: Mutex<BTreeMap<u64, OpenSocket>>,
    next_socket: AtomicU64,
    /// The places of the accounts' running turns ([`TurnSlots`]), by number. The count itself is the
    /// limiter's.
    turns: Mutex<BTreeMap<u64, Turn>>,
    next_turn: AtomicU64,
    /// The bytes of forms being read for each account (`name_key`) and the day they began on.
    reading: Mutex<BTreeMap<(String, u64), u64>>,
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

/// How long after a turn's end its thread may rest before the next one of its queue starts.
const QUEUE_NEXT_SECS: u64 = 1;

/// The places one thread may hold. Its turn counts once however many there are; the oldest go first.
const PLACES_PER_THREAD: usize = 64;

/// One taken place (see [`TurnSlots`]).
struct Turn {
    /// `name_key` of the account.
    account: String,
    /// Where the turn runs; while `detached`, the thread the review was asked for in.
    thread: String,
    detached: bool,
    turn: Option<String>,
    queued: bool,
    /// Since when the app-server can be asked about it.
    ask_from: u64,
    /// Goes up with whatever makes an older look at the app-server say nothing about this place
    /// ([`AccountTurns::changed`]).
    changes: u64,
}

struct AccountTurns {
    svc: Arc<Service>,
    account: String,
    key: String,
}

impl AccountTurns {
    fn in_thread(&self, turn: &Turn, thread: &str) -> bool {
        turn.account == self.key && !turn.detached && turn.thread == thread
    }

    fn remove(&self, turns: &mut BTreeMap<u64, Turn>, place: u64) {
        let Some(gone) = turns.remove(&place) else { return };
        self.changed(turns, &gone.thread);
        if gone.detached || !turns.values().any(|turn| self.in_thread(turn, &gone.thread)) {
            lock(&self.svc.limiter).turn_end(&self.account);
        }
    }

    /// Whether a place other than `place` holds `thread`.
    fn others_in(&self, turns: &BTreeMap<u64, Turn>, place: u64, thread: &str) -> bool {
        turns.iter().any(|(id, turn)| *id != place && self.in_thread(turn, thread))
    }

    /// The turn of `place` runs in `thread`, and a thread counts once. A review that was taken for
    /// another thread moves here from there when its answer comes after all.
    fn attach(&self, turns: &mut BTreeMap<u64, Turn>, place: u64, thread: &str) {
        let Some(turn) = turns.get(&place).filter(|turn| turn.detached || turn.thread != thread) else { return };
        let leaves_one = !turn.detached && self.others_in(turns, place, &turn.thread);
        let joins_one = self.others_in(turns, place, thread);
        if let Some(turn) = turns.get_mut(&place) {
            turn.detached = false;
            turn.thread = thread.to_string();
        }
        match (leaves_one, joins_one) {
            (false, true) => lock(&self.svc.limiter).turn_end(&self.account),
            (true, false) => lock(&self.svc.limiter).turn_running(&self.account),
            _ => {}
        }
    }

    /// Something happened to the places in `thread` that a look taken before it cannot know: a turn
    /// began or ended there, or a place came or went. (A closed thread or a lost connection is none:
    /// "it does not run" stays true.) The account's detached reviews change with it:
    /// which running thread is theirs is told by what the other places hold.
    fn changed(&self, turns: &mut BTreeMap<u64, Turn>, thread: &str) {
        for held in turns.values_mut() {
            if held.account == self.key && (held.detached || held.thread == thread) {
                held.changes += 1;
            }
        }
    }
}

impl TurnSlots for AccountTurns {
    fn chose(&self, choice: &str) {
        self.svc.record(&[("route", "/ws"), ("account", &self.account), ("choice", choice)]);
    }

    fn take(&self, thread: &str, detached: bool) -> Option<u64> {
        let ask_from = self.svc.now().saturating_add(TURN_ANSWER_SECS);
        let mut turns = lock(&self.svc.turns);
        let same: Vec<u64> = turns.iter().filter(|(_, turn)| self.in_thread(turn, thread)).map(|(id, _)| *id).collect();
        if (detached || same.is_empty()) && !lock(&self.svc.limiter).turn_start(&self.account) {
            return None;
        }
        let place = self.svc.next_turn.fetch_add(1, Ordering::Relaxed);
        turns.insert(place, Turn { account: self.key.clone(), thread: thread.to_string(), detached, turn: None, queued: false, ask_from, changes: 0 });
        if !detached && same.len() >= PLACES_PER_THREAD {
            turns.remove(&same[0]);
        }
        Some(place)
    }

    fn give_back(&self, place: u64) {
        self.remove(&mut lock(&self.svc.turns), place);
    }

    fn named(&self, place: u64, thread: &str, turn: &str) {
        let mut turns = lock(&self.svc.turns);
        self.attach(&mut turns, place, thread);
        if let Some(held) = turns.get_mut(&place) {
            held.turn = Some(turn.to_string());
            self.changed(&mut turns, thread);
        }
    }

    fn queued(&self, place: u64) {
        if let Some(held) = lock(&self.svc.turns).get_mut(&place) {
            held.queued = true;
            held.changes += 1;
        }
    }

    fn started(&self, thread: &str, turn: &str) {
        let mut turns = lock(&self.svc.turns);
        self.changed(&mut turns, thread);
        for held in turns.values_mut() {
            if self.in_thread(held, thread) && (held.queued || held.turn.as_deref() == Some(turn)) {
                held.ask_from = 0;
            }
        }
    }

    fn ended(&self, thread: &str, turn: &str) {
        let next = self.svc.now().saturating_add(QUEUE_NEXT_SECS);
        let mut turns = lock(&self.svc.turns);
        let ended: Vec<u64> =
            turns.iter().filter(|(_, held)| self.in_thread(held, thread) && held.turn.as_deref() == Some(turn)).map(|(id, _)| *id).collect();
        for place in ended {
            self.remove(&mut turns, place);
        }
        self.changed(&mut turns, thread);
        for held in turns.values_mut() {
            if held.queued && self.in_thread(held, thread) {
                held.ask_from = next;
            }
        }
    }

    fn closed(&self, thread: &str) {
        for held in lock(&self.svc.turns).values_mut() {
            if self.in_thread(held, thread) && (held.queued || held.turn.is_some()) {
                held.ask_from = 0;
            }
        }
    }

    fn unanswered(&self, place: u64) {
        // A review is looked for by what runs, so it is given the time to start.
        if let Some(held) = lock(&self.svc.turns).get_mut(&place).filter(|held| !held.detached) {
            held.ask_from = 0;
        }
    }

    fn askable(&self) -> Vec<Place> {
        let now = self.svc.now();
        let turns = lock(&self.svc.turns);
        let mine = turns.iter().filter(|(_, held)| held.account == self.key && held.ask_from <= now);
        mine.map(|(id, held)| Place { id: *id, thread: held.thread.clone(), detached: held.detached, changes: held.changes }).collect()
    }

    fn idle(&self, place: &Place) {
        let mut turns = lock(&self.svc.turns);
        if turns.get(&place.id).is_some_and(|held| held.changes == place.changes) {
            self.remove(&mut turns, place.id);
        }
    }

    fn found(&self, place: &Place, thread: &str) -> bool {
        let mut turns = lock(&self.svc.turns);
        if turns.get(&place.id).is_none_or(|held| held.changes != place.changes) {
            return true;
        }
        if self.others_in(&turns, place.id, thread) {
            return false;
        }
        self.attach(&mut turns, place.id, thread);
        self.changed(&mut turns, thread);
        true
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
            journal: std::sync::OnceLock::new(),
            unlocks: std::sync::OnceLock::new(),
            log: std::sync::OnceLock::new(),
            revoke_not_before: Mutex::new(0),
            upstream: tokio::sync::Mutex::new(()),
            sockets: Mutex::new(BTreeMap::new()),
            next_socket: AtomicU64::new(1),
            turns: Mutex::new(BTreeMap::new()),
            next_turn: AtomicU64::new(1),
            reading: Mutex::new(BTreeMap::new()),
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
        let turns = Arc::new(AccountTurns { svc: self.clone(), account: view.account.clone(), key: name_key(&view.account) });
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
                if let Some(journal) = self.journal.get() {
                    journal.remove(&batch.held[i].0.refresh);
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

    /// What the node keeps for this service: the revocation journal and the `unlock` requests in
    /// `folder`, the access log in `log`. The tokens a server before this one left are queued for
    /// revocation. Err when the journal cannot be used: the sign-in must then not be served.
    pub fn keep_in(&self, folder: &FsPath, log: PathBuf) -> Result<(), String> {
        let (journal, left) = Journal::open(folder)?;
        let left = left.into_iter().map(|refresh| Tokens { access: String::new(), refresh }).collect();
        lock(&self.store).requeue(left);
        let _ = self.journal.set(journal);
        let _ = self.unlocks.set(folder.join(UNLOCKS));
        let _ = self.log.set(AccessLog::new(log));
        Ok(())
    }

    /// Records a token set just issued, before anything else is done with it. False: not on disk.
    fn keep(&self, tokens: &Tokens) -> bool {
        match self.journal.get().map(|journal| journal.add(&tokens.refresh)) {
            Some(Err(error)) => {
                eprintln!("public sign-in: the revocation journal: {error}");
                false
            }
            _ => true,
        }
    }

    /// Ends every internet session and revokes its token (PW-55).
    pub async fn end_all(&self) {
        lock(&self.store).end_all();
        self.flush_revocations().await;
    }

    /// For a node whose page is off: revokes what the journal of an earlier server still holds,
    /// however long the primary takes.
    pub async fn drain_revocations(&self) {
        while self.journal.get().is_some_and(|journal| !journal.is_empty()) {
            self.flush_revocations().await;
            if self.journal.get().is_some_and(|journal| !journal.is_empty()) {
                tokio::time::sleep(Duration::from_secs(REVOKE_RETRY_SECS)).await;
            }
        }
    }

    /// Writes one line of the access log, when there is one.
    fn record(&self, fields: &[(&str, &str)]) {
        if let Some(log) = self.log.get() {
            log.write(fields);
        }
    }

    /// Carries out a pending `unlock` for `name`: the request is a file named by the key's hash.
    fn take_unlock(&self, name: &str) {
        if let Some(folder) = self.unlocks.get()
            && std::fs::remove_file(folder.join(sha256_hex(&name_key(name)))).is_ok()
        {
            self.unlock(name);
        }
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
                // No session without its token on disk: nothing could revoke it after a restart.
                if !self.keep(&g.tokens) {
                    lock(&self.store).requeue(vec![g.tokens]);
                    self.flush_revocations().await;
                    return (Reply::failure(401, None), Why::RevokeBacklog);
                }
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
                self.keep(&tokens);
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
                // The new token is recorded before the one it replaces is forgotten.
                if self.keep(&t)
                    && t.refresh != tokens.refresh
                    && let Some(journal) = self.journal.get()
                {
                    journal.remove(&tokens.refresh);
                }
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
    svc.take_unlock(&name);
    let (reply, why) = svc.signin(addr, &name, &password).await;
    let mut response = reply.into_response();
    response.extensions_mut().insert(Logged { account: name_key(&name), result: Some(format!("{why:?}")) });
    response
}

/// What a handler tells the access log about its request.
#[derive(Clone)]
struct Logged {
    account: String,
    result: Option<String>,
}

/// Filled with the session's account as soon as it is known, so that a request refused after that
/// is logged under it too.
#[derive(Clone, Default)]
struct SignedIn(Arc<std::sync::OnceLock<String>>);

/// Every request of the public listener, after its answer (PW-47). The path, never the query.
async fn log_layer(State(svc): State<Arc<Service>>, mut request: Request, next: Next) -> Response {
    let signed_in = SignedIn::default();
    request.extensions_mut().insert(signed_in.clone());
    let address = client_addr(&request).map_or_else(|| "-".to_string(), |addr| addr.to_string());
    let method = request.method().to_string();
    let path = request.uri().path().to_string();
    let response = next.run(request).await;
    let told = response.extensions().get::<Logged>();
    svc.record(&[
        ("address", &address),
        ("method", &method),
        ("route", &path),
        ("status", response.status().as_str()),
        ("account", told.map(|told| told.account.as_str()).or_else(|| signed_in.0.get().map(String::as_str)).unwrap_or("-")),
        ("result", told.and_then(|told| told.result.as_deref()).unwrap_or("-")),
    ]);
    response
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

/// The subprotocol of an upgrade that carries the CSRF value, which the answer has to select.
pub(crate) fn csrf_subprotocol(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .find(|p| p.starts_with(CSRF_SUBPROTOCOL))
        .map(str::to_string)
}

/// What one request holds of its account's uploads on the day it began, also when it goes on past
/// midnight. It is taken before the bytes go on (all of a declared length at once, else each piece as
/// it comes) and settled when this is dropped, however the upload ends: what was received stays
/// counted, the rest is given back.
struct Allowance {
    /// None when the table is full: then nothing fits.
    uploads: Option<Uploads>,
    taken: u64,
    received: u64,
}

impl Allowance {
    fn new(svc: &Service, account: &str, day: u64) -> Self {
        Self { uploads: lock(&svc.limiter).uploads(account, day), taken: 0, received: 0 }
    }

    /// Whether `count` ([`Uploads::file`] or [`Uploads::more`]) has `len` more bytes; they are taken if so.
    fn take(&mut self, len: u64, count: fn(&Uploads, u64) -> Size) -> bool {
        let fits = self.uploads.as_ref().is_some_and(|uploads| count(uploads, len) == Size::Ok);
        if fits {
            self.taken += len;
        }
        fits
    }

    /// Whether the day has room for `len` bytes that are here already; they are counted if so.
    fn receive(&mut self, len: u64) -> bool {
        let fits = len == 0 || self.take(len, Uploads::more);
        if fits {
            self.received += len;
        }
        fits
    }

    /// Gives back all of it: the page itself refused the upload for its size.
    fn refuse(mut self) {
        self.received = 0;
    }
}

impl Drop for Allowance {
    fn drop(&mut self) {
        if let Some(uploads) = &self.uploads {
            uploads.back(self.taken.saturating_sub(self.received));
        }
    }
}

/// The body of an upload of a declared length, noting what has come of it.
struct Received {
    inner: Body,
    /// None once the body ended or broke off.
    allowance: Option<Allowance>,
}

impl HttpBody for Received {
    type Data = <Body as HttpBody>::Data;
    type Error = <Body as HttpBody>::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        let step = Pin::new(&mut self.inner).poll_frame(cx);
        match &step {
            Poll::Ready(Some(Ok(frame))) => {
                if let (Some(data), Some(allowance)) = (frame.data_ref(), &mut self.allowance) {
                    allowance.received += data.len() as u64;
                }
            }
            Poll::Ready(None | Some(Err(_))) => self.allowance = None,
            Poll::Pending => {}
        }
        step
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.inner.size_hint()
    }
}

/// §8's sizes for a signed-in request: an upload within one file's size and the account's day
/// ([`Allowance`]), any other body within `body_max`. Under `/forge/` the files of a form
/// (attachments) are uploads ([`form_within_size`]), JSON is held to `body_max`, and git's own data
/// is not cut. A body that declares no length is read up to its limit before it goes on. `day` is the
/// one the request began on.
async fn within_size(svc: &Service, account: &str, day: u64, request: Request) -> Result<Request, Response> {
    if request.body().is_end_stream() {
        return Ok(request);
    }
    let path = request.uri().path();
    let forge = path.starts_with("/forge/");
    let content_type = request.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let media = content_type.trim_start().to_ascii_lowercase();
    if forge && media.starts_with("multipart/") {
        let boundary = boundary(content_type);
        return form_within_size(svc, account, day, request, &boundary).await;
    }
    if forge && !media.contains("json") {
        return Ok(request);
    }
    let too_large = || bare(StatusCode::PAYLOAD_TOO_LARGE);
    let mut allowance = UPLOAD_PATHS.contains(&path).then(|| Allowance::new(svc, account, day));
    let declared = request.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| crate::ascii_uint::<u64>(v));
    if let Some(len) = declared {
        let Some(mut allowance) = allowance else {
            let size = lock(&svc.limiter).check_body(len);
            return if size == Size::Ok { Ok(request) } else { Err(too_large()) };
        };
        if !allowance.take(len, Uploads::file) {
            return Err(too_large());
        }
        return Ok(request.map(|inner| Body::new(Received { inner, allowance: Some(allowance) })));
    }
    let max = {
        let limiter = lock(&svc.limiter);
        if allowance.is_some() { limiter.config().upload_file_max } else { limiter.config().body_max }
    };
    let (parts, body) = request.into_parts();
    let mut stream = body.into_data_stream();
    let mut read = Vec::new();
    while let Some(piece) = stream.next().await {
        let piece = piece.map_err(|_| bare(StatusCode::BAD_REQUEST))?;
        let len = piece.len() as u64;
        let fits = read.len() as u64 + len <= max && allowance.as_mut().is_none_or(|allowance| allowance.receive(len));
        if !fits {
            if let Some(allowance) = allowance {
                allowance.refuse();
            }
            return Err(too_large());
        }
        read.extend_from_slice(&piece);
    }
    Ok(Request::from_parts(parts, Body::from(read)))
}

/// The bytes of one form being read, counted for its account until it is let go.
struct Reading<'a> {
    svc: &'a Service,
    /// The account and the day the form began on.
    key: (String, u64),
    bytes: u64,
}

impl Reading<'_> {
    /// Whether `more` bytes fit within `max` beside the other forms of the account that began on its day.
    fn add(&mut self, more: u64, max: u64) -> bool {
        let mut reading = lock(&self.svc.reading);
        let all = reading.entry(self.key.clone()).or_default();
        if all.saturating_add(more) > max {
            return false;
        }
        *all += more;
        self.bytes += more;
        true
    }
}

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        let mut reading = lock(&self.svc.reading);
        if let Some(all) = reading.get_mut(&self.key) {
            *all = all.saturating_sub(self.bytes);
            if *all == 0 {
                reading.remove(&self.key);
            }
        }
    }
}

/// A form sent to the forge: each of its files within a file's size, all of them within the account's
/// day, and the rest (its fields and the frame around the files) within `body_max`; it is refused as
/// soon as what came is over one of them. The bytes of its files are taken from the day as they come
/// and stay counted when it breaks off or takes too long; bytes that may be a boundary's count for
/// nothing until the next ones tell ([`FormFiles`]). It is read whole before it goes on; an account's
/// forms of one day together hold no more than a day's files and one body.
async fn form_within_size(svc: &Service, account: &str, day: u64, request: Request, boundary: &str) -> Result<Request, Response> {
    let mut allowance = Allowance::new(svc, account, day);
    let (file_max, rest_max, max) = {
        let limiter = lock(&svc.limiter);
        let cfg = limiter.config();
        (cfg.upload_file_max, cfg.body_max, cfg.upload_account_day_max.saturating_add(cfg.body_max))
    };
    let declared = request.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| crate::ascii_uint::<u64>(v));
    if declared.is_some_and(|len| len > max) {
        return Err(bare(StatusCode::PAYLOAD_TOO_LARGE));
    }
    let mut reading = Reading { svc, key: (name_key(account), day), bytes: 0 };
    let (parts, body) = request.into_parts();
    let mut stream = body.into_data_stream();
    let mut read = Vec::new();
    let mut files = FormFiles::new(boundary);
    loop {
        let piece = stream.next().await.transpose().map_err(|_| bare(StatusCode::BAD_REQUEST))?;
        let before = files.all;
        let mut fits = true;
        match &piece {
            Some(piece) => {
                fits = reading.add(piece.len() as u64, max);
                read.extend_from_slice(piece);
                files.read(piece);
            }
            // No byte is left to tell: what is open is no file's, so it is held to `rest_max`.
            None => files.open = 0,
        }
        let rest = read.len() as u64 - files.all - files.open;
        if !fits || files.largest > file_max || rest > rest_max || !allowance.receive(files.all - before) {
            allowance.refuse();
            return Err(bare(StatusCode::PAYLOAD_TOO_LARGE));
        }
        if piece.is_none() {
            return Ok(Request::from_parts(parts, Body::from(read)));
        }
    }
}

/// The `boundary` of a multipart content type; empty when it names none.
fn boundary(content_type: &str) -> String {
    header_params(content_type).into_iter().find(|(name, _)| name == "boundary").map(|(_, value)| value).unwrap_or_default()
}

/// The parameters of a header's value (`form-data; name="a"`), names in lower case. A quoted value may
/// hold any character, `\` before one taking it as it is; one that is never closed is left out.
fn header_params(value: &str) -> Vec<(String, String)> {
    let mut params = Vec::new();
    let mut rest = value.split_once(';').map_or("", |(_, rest)| rest);
    while !rest.is_empty() {
        let end = rest.find(['=', ';']).unwrap_or(rest.len());
        let name = rest[..end].trim().to_ascii_lowercase();
        let Some(after) = rest[end..].strip_prefix('=') else {
            rest = rest.get(end + 1..).unwrap_or_default();
            continue;
        };
        let after = after.trim_start();
        let Some(quoted) = after.strip_prefix('"') else {
            let (token, next) = after.split_once(';').unwrap_or((after, ""));
            params.push((name, token.trim().to_string()));
            rest = next;
            continue;
        };
        let mut text = String::new();
        let mut chars = quoted.chars();
        loop {
            match chars.next() {
                Some('"') => break,
                Some('\\') => text.extend(chars.next()),
                Some(c) => text.push(c),
                None => return params,
            }
        }
        params.push((name, text));
        rest = chars.as_str().split_once(';').map_or("", |(_, next)| next);
    }
    params
}

/// Whether a part's header line gives its file name: `filename`, or RFC 2231's `filename*` and
/// `filename*0`, of its `Content-Disposition`. A field may be called `filename` and is no file.
fn names_file(line: &str) -> bool {
    line.split_once(':').is_some_and(|(header, value)| {
        header.trim().eq_ignore_ascii_case("content-disposition")
            && header_params(value).iter().any(|(name, _)| name == "filename" || name.starts_with("filename*"))
    })
}

/// Where a [`FormFiles`] is in a multipart body.
enum Part {
    /// The headers of a part: the lines that are over, and the one being read.
    Head(Vec<String>, Vec<u8>),
    File,
    /// What comes before the first boundary, or a field.
    Other,
    /// Behind the last boundary, or anywhere in a form that names no boundary.
    End,
}

/// Where a [`FormFiles`] is in a line of a part's content.
#[derive(Clone, Copy)]
enum Line {
    /// In a line that is no boundary.
    Content,
    /// Behind a carriage return, which may belong to a line end.
    Return,
    /// At the start of a line, or behind this many bytes of the mark.
    Mark(usize),
    /// Behind the mark and a dash.
    Dash,
    /// Behind the mark and blanks; whether the last one is a carriage return.
    Blanks(bool),
}

/// Counts the bytes of the files in a multipart body, the parts whose headers give a file name. It
/// goes from byte to byte and knows nothing of the pieces they come in, so the counts are the same
/// however the body is cut. No count but `open` ever goes down.
struct FormFiles {
    /// `--` and the boundary.
    mark: Vec<u8>,
    part: Part,
    line: Line,
    /// Whether the form's lines end in `\r\n`, as its boundaries show: then a lone `\n` begins no line.
    crlf: bool,
    /// The bytes that are certain to be a file's: of all files, of the one being read, of the largest.
    all: u64,
    file: u64,
    largest: u64,
    /// The last bytes read that may yet prove to be a boundary: its line and the line end before it.
    open: u64,
}

impl FormFiles {
    fn new(boundary: &str) -> Self {
        // Without a boundary there is no file: all of it is the rest.
        let part = if boundary.is_empty() { Part::End } else { Part::Other };
        Self { mark: format!("--{boundary}").into_bytes(), part, line: Line::Mark(0), crlf: false, all: 0, file: 0, largest: 0, open: 0 }
    }

    fn read(&mut self, piece: &[u8]) {
        for byte in piece {
            match self.part {
                Part::Head(..) => self.head(*byte),
                Part::File | Part::Other => self.content(*byte),
                Part::End => return,
            }
        }
    }

    fn head(&mut self, byte: u8) {
        let Part::Head(headers, line) = &mut self.part else { return };
        line.push(byte);
        if byte != b'\n' {
            return;
        }
        let text = String::from_utf8_lossy(line).into_owned();
        line.clear();
        if text.trim_ascii().is_empty() {
            self.part = if headers.iter().any(|header| names_file(header)) { Part::File } else { Part::Other };
            (self.line, self.file) = (Line::Mark(0), 0);
            return;
        }
        // A line that begins with a blank goes on with the header before it.
        match headers.last_mut().filter(|_| text.starts_with([' ', '\t'])) {
            Some(header) => header.push_str(text.trim_end()),
            None => headers.push(text.trim_ascii().to_string()),
        }
    }

    fn content(&mut self, byte: u8) {
        // Whether the whole mark is behind, and nothing else than blanks after it.
        let (marked, returned) = match self.line {
            Line::Mark(n) => (n == self.mark.len(), false),
            Line::Blanks(returned) => (true, returned),
            _ => (false, false),
        };
        let goes_on = match (self.line, byte) {
            (Line::Mark(n), _) if self.mark.get(n) == Some(&byte) => Some(Line::Mark(n + 1)),
            (Line::Mark(_), b'-') if marked => Some(Line::Dash),
            (Line::Dash, b'-') => return self.boundary(Part::End),
            (_, b'\n') if marked => {
                self.crlf = returned;
                return self.boundary(Part::Head(Vec::new(), Vec::new()));
            }
            _ if marked && byte.is_ascii_whitespace() => Some(Line::Blanks(byte == b'\r')),
            (Line::Return, b'\n') => Some(Line::Mark(0)),
            _ => None,
        };
        if let Some(line) = goes_on {
            self.line = line;
            self.open += 1;
            return;
        }
        // No boundary: what was open is content, and only a line end can begin the next one.
        let mut content = std::mem::take(&mut self.open);
        (self.line, self.open) = match byte {
            b'\r' if self.crlf => (Line::Return, 1),
            b'\n' if !self.crlf => (Line::Mark(0), 1),
            _ => (Line::Content, 0),
        };
        content += 1 - self.open;
        if matches!(self.part, Part::File) {
            self.all += content;
            self.file += content;
            self.largest = self.largest.max(self.file);
        }
    }

    fn boundary(&mut self, next: Part) {
        self.open = 0;
        self.part = next;
    }
}

#[cfg(test)]
mod form_tests {
    use super::FormFiles;

    /// The file bytes, the largest file and the open bytes of `pieces` read one after the other.
    fn counts<'a>(pieces: impl IntoIterator<Item = &'a [u8]>) -> (u64, u64, u64) {
        let mut files = FormFiles::new("b7");
        pieces.into_iter().for_each(|piece| files.read(piece));
        (files.all, files.largest, files.open)
    }

    #[test]
    fn a_form_has_the_same_files_however_it_is_cut_into_pieces() {
        let file = "--b7\r\nContent-Disposition: form-data; name=\"a\";\r\n filename=\"b\"\r\n\r\n";
        let field = "--b7 \r\nContent-Disposition: form-data; name=\"filename\"\r\n\r\nabc\r\n";
        for (body, all, largest, open) in [
            (format!("{file}12345\r\n{field}{file}123\r\n--b7--\r\n"), 8, 5, 0),
            // Line ends and lines that only begin like a boundary are the file's.
            (format!("{file}\r\n\r\n--b7x\r\n--b\r\n-\r\n\r\r\n--b7--"), 20, 20, 0),
            (format!("{file}--b7 x\r\n--b7-x\r\n--b7 -\r\n\r\n--b7 \t\r\n"), 24, 24, 0),
            (format!("{file}\n\n\r\n--b7--\r\nafter it\r\n{file}12"), 2, 2, 0),
            // Only the line end that the form's boundaries have begins one.
            (format!("{file}12\n--b7--\n--b7\r\n\r\n--b7--"), 16, 16, 0),
            (format!("before\r\n{file}1\r\n--b7--").replace("\r\n", "\n"), 1, 1, 0),
            (format!("{}1\r\n--b7--", file.replace("\r\n", "\n")), 2, 2, 0),
            (format!("{file}--b7--"), 0, 0, 0),
            // Broken off within a file, a boundary and a head: what may be a boundary's is no file's yet.
            (format!("{file}12\r"), 2, 2, 1),
            (format!("{file}12\r\n--b"), 2, 2, 5),
            (format!("{file}12\r\n--b7 \t "), 2, 2, 9),
            (format!("{file}12\r\n--b7-"), 2, 2, 7),
            (file[..file.len() - 4].to_string(), 0, 0, 0),
            ("no form at all\r\n--".to_string(), 0, 0, 3),
        ] {
            let body = body.as_bytes();
            let whole = (all, largest, open);
            for at in 0..=body.len() {
                assert_eq!(counts([&body[..at], &body[at..]]), whole, "cut at {at}: {}", body.escape_ascii());
            }
            assert_eq!(counts(body.chunks(1)), whole, "byte by byte: {}", body.escape_ascii());
        }
    }
}

async fn session_layer(State(svc): State<Arc<Service>>, request: Request, next: Next) -> Response {
    // Before the session check, which may take until after midnight.
    let day = {
        let now = svc.now();
        lock(&svc.limiter).upload_day(now)
    };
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

    if let Some(signed_in) = request.extensions().get::<SignedIn>() {
        let _ = signed_in.0.set(view.account.clone());
    }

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
    // Let in: from here on its body may take its time, as `public.rs` has it for the shared routes.
    if let Some(connection) = request.extensions().get::<crate::public_serve::Connection>() {
        connection.mark();
    }
    let mut request = match within_size(&svc, &view.account, day, request).await {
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
        svc.keep(&tokens);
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
        .layer(axum::middleware::from_fn_with_state(service.clone(), session_layer));
    open.merge(session).layer(axum::middleware::from_fn_with_state(service, log_layer))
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
