//! The browser sign-in of `ragon web` (specs/DREAMFERENCE_AUTH.md §5.8, §14.4).
//!
//! `ragon web` has no accounts of its own. The login page signs in with the primary's `/oauth/token`
//! password grant (through this server, so the page stays same-origin) and keeps the JWT in the
//! browser's local storage. This module forwards the page's calls to the accounts service on
//! loopback, checks a Bearer JWT with the service's own `/ragon/v1/users/me`, and holds the
//! browser session's tokens for the app-server: handed over with `chatgptAuthTokens`, refreshed
//! when the app-server sends `account/chatgptAuthTokens/refresh`.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use serde_json::Value;
use serde_json::json;
use tokio::net::TcpStream;
use tokio::sync::mpsc::UnboundedSender;
use tokio_tungstenite::tungstenite::Message as UpstreamMessage;

use crate::app_session::session_of;
use crate::auth;
use crate::kept_sign_ins::{self, Kept, Tokens};
use crate::relay::next_internal_id;

/// The accounts service on loopback (`ports.py` ACCOUNTS_PORT).
pub const ACCOUNTS_ADDR: &str = "127.0.0.1:18100";

/// The accounts address (and Account page URL) of a server whose sign-in back end is off: a
/// Windows node whose pinned forwarder could not start. Every call fails at once, before any
/// connection, so a password or token is never sent to whatever else holds the accounts port.
pub const ACCOUNTS_OFF: &str = "";

/// The OAuth client id of the browser page.
pub const CLIENT_ID: &str = "ragon-web";

/// How long a verified Bearer is trusted before the service is asked again.
const VERIFIED_FOR: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);
/// A company callback waits for its turn behind three others, each with 12 seconds for the provider
/// (`accounts_parallel_server.py` `MAX_CALLBACKS`, `accounts_enterprise_http.py` `BUDGET_S`).
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(55);
const MAX_ANSWER_BYTES: u64 = 1024 * 1024;

/// Who a verified token belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub user_id: String,
    pub username: String,
    pub role: String,
    /// The API key's name when the credential is a key (the accounts service says it); None for a
    /// signed-in session's JWT.
    pub key_name: Option<String>,
    /// Whether the accounts service attests the credential as a live binding's own key
    /// (`binding_verified: true` on `/ragon/v1/users/me`, AUTH §14.1). False for a session's JWT and
    /// a person's own key, which are not refused for it.
    pub binding_verified: bool,
}

/// The name prefix of the key the primary mints for a chat or phone binding (AUTH §14.1;
/// `dreamference/accounts/accounts_bindings.py` `KEY_PREFIX`).
pub const BINDING_KEY_PREFIX: &str = "bridge-";

impl Identity {
    /// Whether the credential is a bridge's binding key: the caller is a phone bridge, held to the
    /// phone-bridge limits, never a person's browser or terminal. The name alone is no proof (a
    /// person may name a key `bridge-…`): the accounts service must attest the credential.
    pub fn is_binding(&self) -> bool {
        self.binding_verified && self.key_name.as_deref().is_some_and(|name| name.starts_with(BINDING_KEY_PREFIX))
    }

    /// The identity of a `/ragon/v1/users/me` answer. A session's JWT and a person's own key carry
    /// `binding_verified: false` and are the person; a key in the binding namespace that the service
    /// does not attest (unbound, revoked binding, legacy or self-named) opens nothing.
    fn from_profile(profile: &Value) -> Option<Identity> {
        let binding_verified = profile.get("binding_verified") == Some(&Value::Bool(true));
        let key_name = profile.get("key_name").and_then(Value::as_str).map(str::to_string);
        if key_name.as_deref().is_some_and(|name| name.starts_with(BINDING_KEY_PREFIX)) && !binding_verified {
            return None;
        }
        let username = profile.get("username")?.as_str()?.to_string();
        let user_id = match profile.get("user_id").or_else(|| profile.get("id")) {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Number(number)) => number.to_string(),
            _ => username.clone(),
        };
        let role = profile.get("role").and_then(Value::as_str).unwrap_or("user").to_string();
        Some(Identity { user_id, username, role, key_name, binding_verified })
    }
}

/// A live bridge binding attested by Accounts for the presented credential.
pub struct LiveBridgeBinding {
    pub user_id: String,
    pub role: String,
}

/// A refresh token and how many rotations it is away from the one the sign-in brought.
#[derive(Clone, Debug)]
struct Refresh {
    token: String,
    step: u64,
    /// When the accounts service's answer brought it, as a count of the answers this server got.
    /// Two different successors of one step are more than 30 seconds apart at the service.
    issued: u64,
}

impl Refresh {
    /// Whether this one was issued after `other`. At the same step the later answer has the newer
    /// token: the accounts service replaces an offer nobody redeemed (`refresh_rotation.py`).
    fn follows(&self, other: &Refresh) -> bool {
        self.step > other.step || (self.step == other.step && self.token != other.token && self.issued > other.issued)
    }
}

/// The tokens of one browser's session. The app-server works under the one handed over last.
#[derive(Clone, Debug)]
struct Handoff {
    /// Which sign-in this is. Every hand-over gets its own number, also one with the same tokens,
    /// and keeps it through its refreshes.
    generation: u64,
    /// The accounts service's number of the session (`session_of`), the same through all renewals.
    session: Option<u64>,
    /// The last pair whose account was checked. Both halves change together.
    access_token: String,
    refresh: Refresh,
    /// A successor of `refresh` whose account could not be checked yet. Only the next refresh uses
    /// it: `refresh` is spent.
    pending: Option<Refresh>,
    /// The refresh token the browser holds: the last one it gave or was answered with. The
    /// app-server's own refreshes rotate past it.
    browser: Refresh,
    /// The token that browser last asked with. It still holds this one when the answer that brought
    /// `browser` was lost on its way.
    asked: String,
    /// The hash of the cookie the hand-over gave that browser (`HANDOFF_COOKIE`). None: it gave none.
    bound: Option<String>,
    /// What seals its tokens on disk, made from that cookie. None: it is not kept there.
    key: Option<kept_sign_ins::Key>,
    identity: Identity,
}

impl Handoff {
    /// Whether the hand-over gave its browser the cookie `had`.
    fn given_to(&self, had: Option<&str>) -> bool {
        self.bound.is_some() && self.bound == had.map(auth::sha256_hex)
    }

    /// The refresh token to present next.
    fn next(&self) -> &Refresh {
        self.pending.as_ref().unwrap_or(&self.refresh)
    }

    /// Whether the service has replaced the offer `successor` with a later one the session holds.
    fn replaced(&self, successor: &Refresh) -> bool {
        [Some(&self.refresh), self.pending.as_ref()].into_iter().flatten().any(|held| held.step == successor.step && held.follows(successor))
    }
}

/// How many browsers' sessions are held; the longest unused goes first.
const MAX_BROWSERS: usize = 16;

/// The browsers' sessions of one `ragon web`, the longest unused first.
#[derive(Default)]
struct Sessions {
    held: Vec<Handoff>,
    /// Those of before the last start, until their browser comes with its cookie.
    kept: Vec<Kept>,
    /// The generation of the one the app-server works under.
    current: Option<u64>,
}

impl Sessions {
    fn current(&self) -> Option<&Handoff> {
        self.of(self.current?)
    }

    fn of(&self, generation: u64) -> Option<&Handoff> {
        self.held.iter().find(|held| held.generation == generation)
    }

    /// Ends the sessions `over` picks by their number and by whether the browser with the cookie `had`
    /// handed them over. Returns the numbers of those.
    fn end(&mut self, had: Option<&str>, over: impl Fn(Option<u64>, bool) -> bool) -> Vec<u64> {
        let had_hash = had.map(auth::sha256_hex);
        let mut ended = Vec::new();
        self.held.retain(|held| {
            let goes = over(held.session, held.given_to(had));
            if goes { ended.extend(held.session) }
            !goes
        });
        self.kept.retain(|kept| {
            let goes = over(kept.session, Some(&kept.cookie) == had_hash.as_ref());
            if goes { ended.extend(kept.session) }
            !goes
        });
        if self.current().is_none() {
            self.current = None;
        }
        ended
    }

    fn drop_one(&mut self, generation: u64) {
        self.held.retain(|held| held.generation != generation);
        self.current = self.current.filter(|current| *current != generation);
    }

    /// Takes a new sign-in in as the one the app-server works under. The one before stays only when its
    /// browser can prove itself, and the longest unused go when there are too many.
    fn take(&mut self, new: Handoff) {
        self.held.retain(|held| held.key.is_some());
        self.current = Some(new.generation);
        self.held.push(new);
        let over = (self.held.len() + self.kept.len()).saturating_sub(MAX_BROWSERS);
        let kept = over.min(self.kept.len());
        self.kept.drain(..kept);
        self.held.drain(..over - kept);
    }
}

/// A refresh on its way to the accounts service: the session it started from and the token it
/// presents. Its answer changes that session only.
#[derive(Clone, Debug)]
pub struct Renewal {
    started: Handoff,
    presented: Refresh,
    /// The token the browser asked with. None: the app-server's own refresh.
    asked: Option<String>,
}

impl Renewal {
    /// The refresh token to send to the accounts service.
    pub fn token(&self) -> &str {
        &self.presented.token
    }
}

/// What became of a refresh.
enum Renewed {
    /// The session's access token now, from this refresh or from another one that was first.
    Token(String),
    /// The answer named another account: the session was ended.
    Ended,
    /// The new token's account could not be checked. The session keeps its checked pair.
    Unchecked,
    /// The session this refresh started from is gone.
    Gone,
}

/// What a browser is told about the token set its refresh brought.
enum Told {
    Set,
    OtherAccount,
    /// The account could not be checked, or the service has replaced this offer meanwhile and using
    /// it would end the session.
    Unchecked,
    /// Signed out, or signed in anew, while the refresh was on its way.
    Gone,
}

/// The sign-in state of one `ragon web`.
pub struct Login {
    addr: String,
    sessions: Mutex<Sessions>,
    /// Where they are kept over a restart. None: nowhere.
    store: Option<PathBuf>,
    /// Counts the sign-ins held (`Handoff::generation`).
    numbers: AtomicU64,
    /// Counts the sign-ins and sign-outs (`mark`).
    generations: AtomicU64,
    /// The sessions (`session_of`) signed out here, or replaced by a newer sign-in of the same browser,
    /// newest last: a hand-over of one of them that arrives late opens nothing. With a replaced one goes
    /// the sign-in that replaced it, for `discard`.
    ended: Mutex<VecDeque<(u64, Option<u64>)>>,
    /// Counts the answers that brought a token set (`Refresh::issued`).
    issues: AtomicU64,
    verified: Mutex<HashMap<String, (Instant, Identity)>>,
    upstreams: Mutex<HashMap<u64, UnboundedSender<UpstreamMessage>>>,
    /// Ids of the `account/login/start` requests sent, whose answers the page never sees.
    sent: Mutex<std::collections::HashSet<i64>>,
}

/// The body the invite page posts to the service: the one-time secret (link token or short code)
/// and the name and password the person chose. The admin's side never builds this.
pub fn invite_redeem_body(secret: &str, username: &str, password: &str) -> Value {
    json!({"secret": secret.trim(), "username": username.trim(), "password": password})
}

/// The `Authorization: Bearer` value of a request, when it has one.
pub fn bearer(header: Option<&str>) -> Option<&str> {
    let token = header?.strip_prefix("Bearer ")?.trim();
    (!token.is_empty()).then_some(token)
}

/// `application/x-www-form-urlencoded` of `fields`.
pub fn form_encode(fields: &[(&str, &str)]) -> String {
    fn escape(text: &str) -> String {
        let mut out = String::new();
        for byte in text.bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
                _ => out.push_str(&format!("%{byte:02X}")),
            }
        }
        out
    }
    fields.iter().map(|(name, value)| format!("{}={}", escape(name), escape(value))).collect::<Vec<_>>().join("&")
}

/// One HTTP request to the service at `addr`; the status and the JSON body (Null when empty).
pub async fn call(addr: &str, method: &str, path: &str, headers: &[(&str, &str)], body: Option<(&str, &str)>) -> Result<(u16, Value), String> {
    call_within(ANSWER_TIMEOUT, addr, method, path, headers, body).await
}

async fn call_within(
    limit: Duration,
    addr: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<(&str, &str)>,
) -> Result<(u16, Value), String> {
    let (status, body, _) = exchange_within(limit, addr, method, path, headers, body).await?;
    Ok((status, body))
}

/// Delivers a counts-only observation to the node's local accounts service.
pub(crate) async fn report_sessions(addr: &str, service_key: &str, refresh: &str, count: usize) {
    if !addr.parse::<std::net::SocketAddr>().is_ok_and(|addr| addr.ip().is_loopback())
        || !service_key.starts_with("sk-ragon-")
    {
        return;
    }
    let authorization = format!("Bearer {service_key}");
    let headers = [("Authorization", authorization.as_str()), ("X-Ragon-Web-Session", refresh)];
    let body = json!({ "sessions": count }).to_string();
    let request = call(addr, "POST", "/internal/usage/web-sessions", &headers, Some(("application/json", &body)));
    let _ = tokio::time::timeout(Duration::from_millis(500), request).await;
}

/// The `Retry-After` of a raw answer: the seconds a sign-in limit asks the caller to wait.
pub fn retry_after(raw: &[u8]) -> Option<String> {
    let head = String::from_utf8_lossy(raw.windows(4).position(|window| window == b"\r\n\r\n").map_or(raw, |end| &raw[..end])).into_owned();
    head.lines().filter_map(|line| line.split_once(':')).find(|(name, _)| name.trim().eq_ignore_ascii_case("retry-after")).and_then(|(_, value)| retry_seconds(value))
}

fn retry_seconds(value: &str) -> Option<String> {
    let seconds = value.trim();
    (!seconds.is_empty() && seconds.bytes().all(|byte| byte.is_ascii_digit())).then(|| seconds.to_owned())
}

/// One request to the service, with a bounded HTTP response and any retry delay.
async fn exchange(
    addr: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<(&str, &str)>,
) -> Result<(u16, Value, Option<String>), String> {
    exchange_within(ANSWER_TIMEOUT, addr, method, path, headers, body).await
}

async fn exchange_within(
    limit: Duration,
    addr: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<(&str, &str)>,
) -> Result<(u16, Value, Option<String>), String> {
    use axum::body::Body;
    use axum::http::{Request, header};
    use hyper_util::rt::TokioIo;

    if addr == ACCOUNTS_OFF {
        return Err("the accounts service is not reachable".to_string());
    }
    let stream = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
        Ok(Ok(stream)) => stream,
        _ => return Err("the accounts service is not reachable".to_string()),
    };
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, addr)
        .header(header::ACCEPT, "application/json")
        .header(header::CONNECTION, "close");
    for &(name, value) in headers {
        request = request.header(name, value);
    }
    let payload = if let Some((content_type, text)) = body {
        request = request.header(header::CONTENT_TYPE, content_type);
        text
    } else {
        ""
    };
    let request = request
        .header(header::CONTENT_LENGTH, payload.len())
        .body(Body::from(payload.to_owned()))
        .map_err(|_| "bad header")?;
    let sent = async {
        use tokio::io::AsyncReadExt;

        let (read, write) = stream.into_split();
        let bounded = tokio::io::join(read.take(MAX_ANSWER_BYTES), write);
        let (mut client, connection) = hyper::client::conn::http1::Builder::new()
            .max_buf_size(32 * 1024)
            .title_case_headers(true)
            .handshake(TokioIo::new(bounded))
            .await
            .ok()?;
        let mut driver = tokio::task::JoinSet::new();
        driver.spawn(connection);
        let response = client.send_request(request).await.ok()?;
        let (parts, body) = response.into_parts();
        let body = axum::body::to_bytes(Body::new(body), MAX_ANSWER_BYTES as usize).await.ok()?;
        let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let retry = parts.headers.get(header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(retry_seconds);
        Some((parts.status.as_u16(), body, retry))
    };
    match tokio::time::timeout(limit, sent).await {
        Ok(Some(reply)) => Ok(reply),
        _ => Err("the accounts service did not answer".to_string()),
    }
}

impl Login {
    pub fn new(addr: &str) -> Login {
        Login { addr: addr.to_string(), sessions: Mutex::default(), store: None, numbers: AtomicU64::new(0), generations: AtomicU64::new(0), ended: Mutex::default(), issues: AtomicU64::new(0), verified: Mutex::new(HashMap::new()), upstreams: Mutex::new(HashMap::new()), sent: Mutex::new(Default::default()) }
    }

    /// `new` for the `ragon web` of the state folder `state`: the browsers it held before a restart can
    /// still renew.
    pub fn kept_in(addr: &str, state: &Path) -> Login {
        let store = kept_sign_ins::file(state);
        let mut login = Login::new(addr);
        login.sessions.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner).kept = kept_sign_ins::load(&store, MAX_BROWSERS);
        login.store = Some(store);
        login
    }

    fn sessions(&self) -> MutexGuard<'_, Sessions> {
        self.sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Writes the sessions down, to be called after every change and before anyone is told of it.
    fn keep(&self, sessions: &Sessions) {
        let Some(store) = &self.store else { return };
        let mut all = sessions.kept.clone();
        all.extend(sessions.held.iter().filter_map(|held| {
            let tokens = Tokens { next: held.next().token.clone(), browser: held.browser.token.clone(), asked: held.asked.clone() };
            Kept::seal(held.key.as_ref()?, held.bound.as_ref()?, &held.identity.user_id, held.session, &tokens)
        }));
        kept_sign_ins::save(store, &all);
    }

    /// Opens what was kept of the browser with the cookie `secret` before the last start.
    fn reopen(&self, sessions: &mut Sessions, secret: &str) {
        let cookie = auth::sha256_hex(secret);
        let Some(at) = sessions.kept.iter().position(|kept| kept.cookie == cookie) else { return };
        let kept = sessions.kept.remove(at);
        let key = kept_sign_ins::key(secret);
        let Some(tokens) = kept.open(&key) else { return };
        let refresh = |token: String| Refresh { token, step: 0, issued: 0 };
        sessions.held.push(Handoff {
            generation: self.numbers.fetch_add(1, Ordering::Relaxed),
            session: kept.session,
            access_token: String::new(),
            refresh: refresh(tokens.next),
            pending: None,
            browser: refresh(tokens.browser),
            asked: tokens.asked,
            bound: Some(kept.cookie),
            key: Some(key),
            // Only the account counts: the app-server never works under this one, and the browser's next
            // hand-over brings the rest.
            identity: Identity { user_id: kept.account, username: String::new(), role: String::new(), key_name: None, binding_verified: false },
        });
    }

    /// The service's answer to a grant at `/oauth/token`, passed on unchanged.
    pub async fn token(&self, fields: &[(&str, &str)]) -> Result<(u16, Value), String> {
        call(&self.addr, "POST", "/oauth/token", &[], Some(("application/x-www-form-urlencoded", &form_encode(fields)))).await
    }

    /// A company sign-in step (`enterprise.rs`), naming the browser's address for the rate limits.
    /// `bearer` is the signed-in browser's own `Authorization`, which linking needs.
    pub async fn enterprise(&self, step: &str, body: &Value, peer: &str, bearer: Option<&str>) -> Result<(u16, Value), String> {
        let path = format!("/internal/enterprise/{step}");
        let mut headers = vec![("X-Ragon-Peer", peer)];
        headers.extend(bearer.map(|bearer| ("Authorization", bearer)));
        let limit = if step == "callback" { CALLBACK_TIMEOUT } else { ANSWER_TIMEOUT };
        call_within(limit, &self.addr, "POST", &path, &headers, Some(("application/json", &body.to_string()))).await
    }

    /// A step of the page behind an invite or reset link (`invite.rs`), counted by `peer` and
    /// answered with the `Retry-After` of a limit.
    pub async fn invite(&self, step: &str, body: &Value, peer: &str) -> Result<(u16, Value, Option<String>), String> {
        let path = format!("/internal/invite/{step}");
        exchange(&self.addr, "POST", &path, &[(crate::account::RELAY_HEADER, peer)], Some(("application/json", &body.to_string()))).await
    }

    /// A browser's own grant: the service counts wrong passwords by `peer`, the browser's
    /// address (`X-Ragon-Peer`), and a limited answer comes back with its `Retry-After`.
    pub async fn token_from(&self, peer: &str, fields: &[(&str, &str)]) -> Result<(u16, Value, Option<String>), String> {
        exchange(&self.addr, "POST", "/oauth/token", &[(crate::account::RELAY_HEADER, peer)], Some(("application/x-www-form-urlencoded", &form_encode(fields)))).await
    }

    /// `as_user` for a browser's device code: counted by `peer` (`X-Ragon-Peer`), answered with
    /// the `Retry-After` of a limit.
    pub async fn as_user_from(&self, peer: &str, method: &str, path: &str, token: &str, body: Option<&Value>) -> Result<(u16, Value, Option<String>), String> {
        let bearer = format!("Bearer {token}");
        let text = body.map(Value::to_string);
        let headers = [("Authorization", bearer.as_str()), (crate::account::RELAY_HEADER, peer)];
        exchange(&self.addr, method, path, &headers, text.as_deref().map(|text| ("application/json", text))).await
    }

    /// A call to the service on behalf of the signed-in user.
    pub async fn as_user(&self, method: &str, path: &str, token: &str, body: Option<&Value>) -> Result<(u16, Value), String> {
        let bearer = format!("Bearer {token}");
        let text = body.map(Value::to_string);
        call(&self.addr, method, path, &[("Authorization", &bearer)], text.as_deref().map(|text| ("application/json", text))).await
    }

    /// Resolve a public admin session only from a complete, bounded identity response.
    pub(crate) async fn public_admin_identity(&self, token: &str) -> Result<(u16, Value), String> {
        use axum::body::Body;
        use axum::http::{Request, header};
        use hyper_util::rt::TokioIo;

        let mut bearer = axum::http::HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| "bad bearer")?;
        bearer.set_sensitive(true);
        let request = Request::get("/internal/admin/identity").header(header::HOST, &self.addr)
            .header(header::AUTHORIZATION, bearer).header(header::ACCEPT, "application/json")
            .header(header::CONNECTION, "close")
            .body(Body::empty()).map_err(|_| "bad identity request")?;
        let exchange = async {
            let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&self.addr))
                .await.map_err(|_| "identity connection timed out")?.map_err(|_| "identity service unavailable")?;
            let (mut client, connection) = hyper::client::conn::http1::Builder::new().max_buf_size(32 * 1024)
                .handshake(TokioIo::new(stream)).await.map_err(|_| "identity service unavailable")?;
            let mut driver = tokio::task::JoinSet::new();
            driver.spawn(connection);
            let response = client.send_request(request).await.map_err(|_| "invalid identity response")?;
            let status = response.status().as_u16();
            let body = axum::body::to_bytes(Body::new(response.into_body()), MAX_ANSWER_BYTES as usize)
                .await.map_err(|_| "incomplete or oversized identity response")?;
            Ok((status, serde_json::from_slice(&body).unwrap_or(Value::Null)))
        };
        tokio::time::timeout(ANSWER_TIMEOUT, exchange).await.map_err(|_| "identity response timed out")?
    }

    /// Who the Bearer JWT is, asked of the service (so revoked sessions stop at once, after at most
    /// the short cache). None when the service refuses it or cannot be reached: it opens nothing.
    pub async fn verify(&self, token: &str) -> Option<Identity> {
        self.check(token).await.ok().flatten()
    }

    /// `verify` that tells a refusal (`Ok(None)`) from a check that could not be made now (`Err`): that
    /// one opens nothing either, and says nothing about the token.
    pub async fn check(&self, token: &str) -> Result<Option<Identity>, String> {
        let key = crate::auth::sha256_hex(token);
        {
            let mut verified = self.verified.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            verified.retain(|_, (when, _)| when.elapsed() < VERIFIED_FOR);
            if let Some((_, identity)) = verified.get(&key) {
                return Ok(Some(identity.clone()));
            }
        }
        let (status, profile) = self.as_user("GET", "/ragon/v1/users/me", token, None).await?;
        let identity = match status {
            200 => match Identity::from_profile(&profile) {
                Some(identity) => identity,
                // An answer about a credential that opens no session, such as a key without its binding.
                None if profile["username"].is_string() => return Ok(None),
                None => return Err(UNCHECKED.to_string()),
            },
            401 | 403 => return Ok(None),
            _ => return Err(UNCHECKED.to_string()),
        };
        self.verified.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, (Instant::now(), identity.clone()));
        Ok(Some(identity))
    }

    /// Ask Accounts on every poll so an unbound or revoked credential cannot use cached identity.
    /// The attestation must describe this credential, independently of its name.
    pub async fn verify_live_binding(&self, token: &str) -> Option<LiveBridgeBinding> {
        let (status, profile) = self.as_user("GET", "/ragon/v1/users/me", token, None).await.ok()?;
        if status != 200 || profile.get("binding_verified")?.as_bool() != Some(true) {
            return None;
        }
        let user_id = profile.get("user_id")?.as_str().filter(|id| !id.is_empty())?.to_string();
        let role = profile.get("role")?.as_str()?.to_string();
        Some(LiveBridgeBinding { user_id, role })
    }

    /// The `account/login/start` request that gives the app-server the session's tokens.
    pub fn login_request(&self, access_token: &str, identity: &Identity) -> Value {
        let id = next_internal_id();
        self.sent.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(id);
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "account/login/start",
            "params": {
                "type": "chatgptAuthTokens",
                "accessToken": access_token,
                "chatgptAccountId": identity.user_id,
                "chatgptPlanType": identity.role,
            },
        })
    }

    /// The access token of the sign-in held for the app-server, when one is.
    pub(crate) fn access_token(&self) -> Option<String> {
        self.sessions().current().map(|held| held.access_token.clone())
    }

    /// Keeps the browser session's tokens and hands them to every app-server connection.
    /// Returns how many connections were told.
    pub fn set_session(&self, access_token: &str, refresh_token: &str, identity: Identity) -> usize {
        self.hand_over(None, access_token, refresh_token, identity, None, None).unwrap_or(0)
    }

    /// The mark of the latest sign-in or sign-out: taken before a hand-over's token is checked, and
    /// given to `set_session_since`.
    pub fn mark(&self) -> u64 {
        self.generations.load(Ordering::Relaxed)
    }

    /// `set_session` for the browser that is given the cookie `secret` and brought `had`, unless someone
    /// signed in or out since `mark`, or this session was signed out or replaced: None, and nothing changes.
    pub fn set_session_since(&self, mark: u64, access_token: &str, refresh_token: &str, identity: Identity, secret: &str, had: Option<&str>) -> Option<usize> {
        self.hand_over(Some(mark), access_token, refresh_token, identity, Some(secret), had)
    }

    fn hand_over(&self, since: Option<u64>, access_token: &str, refresh_token: &str, identity: Identity, secret: Option<&str>, had: Option<&str>) -> Option<usize> {
        let mut sessions = self.sessions();
        if since.is_some_and(|mark| mark != self.mark()) {
            return None;
        }
        let session = session_of(access_token);
        if let Some(sid) = session {
            if self.ended.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().any(|(over, _)| *over == sid) {
                return None;
            }
            // Session numbers only grow: of two sign-ins of one browser the greater is the newer one.
            let had_hash = had.map(auth::sha256_hex);
            let held = sessions.held.iter().filter(|held| held.given_to(had)).map(|held| held.session);
            let kept = sessions.kept.iter().filter(|kept| Some(&kept.cookie) == had_hash.as_ref()).map(|kept| kept.session);
            match held.chain(kept).flatten().max() {
                Some(held) if held > sid => return None,
                Some(held) if held < sid => self.end(held, Some(sid)),
                _ => {}
            }
        }
        self.generations.fetch_add(1, Ordering::Relaxed);
        // One browser has one session here, and one session one browser.
        sessions.end(had, |of, its_own| its_own || (of.is_some() && of == session));
        let refresh = Refresh { token: refresh_token.to_string(), step: 0, issued: 0 };
        sessions.take(Handoff {
            generation: self.numbers.fetch_add(1, Ordering::Relaxed),
            session,
            access_token: access_token.to_string(),
            refresh: refresh.clone(),
            pending: None,
            browser: refresh,
            asked: refresh_token.to_string(),
            bound: secret.map(auth::sha256_hex),
            key: secret.filter(|_| !refresh_token.is_empty()).map(kept_sign_ins::key),
            identity: identity.clone(),
        });
        self.keep(&sessions);
        drop(sessions);
        let mut told = 0;
        for tx in self.upstreams.lock().unwrap_or_else(std::sync::PoisonError::into_inner).values() {
            if tx.send(UpstreamMessage::text(self.login_request(access_token, &identity).to_string())).is_ok() {
                told += 1;
            }
        }
        Some(told)
    }

    /// To be called before a browser's refresh goes out with `presented`: Some when that is the token
    /// the session's browser holds; `Renewal::token` is then the one to send. The browser the session
    /// was handed over by proves itself with the cookie it got (`secret`) and goes on with the session's
    /// current token, however often the app-server renewed it, also with the token it asked with last,
    /// whose answer it may never have got. Anyone else who has the token, such as
    /// the holder of a copy, sends it as it is, so the accounts service's reuse rule holds for them: a
    /// spent token is good for 30 seconds only.
    pub fn browser_presents(&self, presented: &str, secret: Option<&str>) -> Option<Renewal> {
        let mut sessions = self.sessions();
        if let Some(secret) = secret {
            self.reopen(&mut sessions, secret);
        }
        let its_own = |held: &&Handoff| held.given_to(secret) && (held.browser.token == presented || held.asked == presented);
        let held = sessions.held.iter().find(its_own).or_else(|| sessions.held.iter().find(|held| held.browser.token == presented))?;
        let its_own = its_own(&held);
        let sent = if its_own { held.next() } else { &held.browser };
        Some(Renewal { started: held.clone(), presented: sent.clone(), asked: Some(presented.to_string()) })
    }

    /// Takes the service's answer to a browser's refresh into the session that refresh started from,
    /// like the app-server's own, and returns what the browser is told. A refusal or a failure is
    /// passed on as it came. A token set is passed on only when this answer's own check named the
    /// session's account and that sign-in is still the current one; otherwise the browser gets an
    /// error without any token, and an unchecked successor stays in the session. It runs to its end also when the browser hangs up: the token
    /// it presented is spent. A refresh the session does not track (None) is passed on unchanged.
    pub async fn browser_answered(self: &Arc<Self>, renewal: Option<Renewal>, status: u16, answer: Value) -> (u16, Value) {
        let Some(renewal) = renewal else { return (status, answer) };
        if !(200..300).contains(&status) {
            self.not_renewed(&renewal, refuses(status, &answer));
            return (status, answer);
        }
        let withheld = || (502, unavailable("The new token could not be checked: try again."));
        let text = |name: &str| answer.get(name).and_then(Value::as_str).filter(|t| !t.is_empty());
        let Some(access) = text("access_token").map(str::to_string) else { return withheld() };
        let successor = self.successor(&renewal, text("refresh_token"));
        let login = self.clone();
        match tokio::spawn(async move { login.adopt_browsers(&renewal, &access, successor).await }).await {
            Ok(Told::Set) => (status, answer),
            Ok(Told::OtherAccount) => (400, json!({ "error": "invalid_grant", "error_description": "The session ended: sign in again." })),
            Ok(Told::Gone) => (409, json!({ "error": { "code": "session_changed", "message": "The session changed while it was renewed." } })),
            Ok(Told::Unchecked) | Err(_) => withheld(),
        }
    }

    /// `adopt` for a browser's refresh, which also moves the browser's token when the browser is told
    /// the new set.
    async fn adopt_browsers(&self, renewal: &Renewal, access: &str, successor: Refresh) -> Told {
        let account = self.verify(access).await.map(|identity| identity.user_id);
        let ours = account.as_ref().map(|account| *account == renewal.started.identity.user_id);
        let mut sessions = self.sessions();
        settle(&mut sessions, renewal, access, successor.clone(), account);
        let now = sessions.held.iter_mut().find(|now| now.generation == renewal.started.generation);
        let told = match now {
            _ if ours == Some(false) => Told::OtherAccount,
            None => Told::Gone,
            Some(now) if ours.is_none() || now.replaced(&successor) => Told::Unchecked,
            Some(now) => {
                if successor.follows(&now.browser) {
                    now.browser = successor;
                    now.asked = renewal.asked.clone().unwrap_or_default();
                }
                Told::Set
            }
        };
        self.keep(&sessions);
        told
    }

    /// A sign-out with `access_token`, by the browser that brought the cookie `had`. It ends that sign-in,
    /// also for a hand-over of it still on its way, and the session held here when it is that one or an
    /// older one of the same browser. Another sign-in stands. A token that names no session ends the held one.
    pub fn sign_out(&self, access_token: &str, had: Option<&str>) {
        let Some(sid) = session_of(access_token) else { return self.clear_session() };
        let mut sessions = self.sessions();
        self.end(sid, None);
        sessions.end(had, |of, its_own| of.is_none_or(|of| of == sid || (of < sid && its_own)));
        if sessions.current.is_none() {
            self.generations.fetch_add(1, Ordering::Relaxed);
        }
        self.keep(&sessions);
    }

    /// A sign-out by the browser that brought the cookie `had`, whose token cannot be checked any more: it
    /// ends the session held here when that browser handed it over, up to the sign-in `of` when it names one.
    pub fn leave(&self, of: Option<u64>, had: Option<&str>) {
        let mut sessions = self.sessions();
        let held = sessions.current;
        for sid in sessions.end(had, |sid, its_own| its_own && of.is_none_or(|of| sid.is_none_or(|sid| sid <= of))) {
            self.end(sid, None);
        }
        if sessions.current != held {
            self.generations.fetch_add(1, Ordering::Relaxed);
        }
        self.keep(&sessions);
    }

    /// Remembers that the session `sid` is over: the last 1024 are enough for requests on their way.
    fn end(&self, sid: u64, by: Option<u64>) {
        let mut ended = self.ended.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(over) = ended.iter_mut().find(|(over, _)| *over == sid) {
            // Signed out as well: no `discard` brings it back.
            over.1 = over.1.and(by);
            return;
        }
        if ended.len() == 1024 {
            ended.pop_front();
        }
        ended.push_back((sid, by));
    }

    /// The browser did not keep the sign-in `sid`: another one of its own had overtaken it. It is over
    /// here, and what it had replaced may be handed over again. Another sign-in held here stays.
    pub fn discard(&self, sid: u64) {
        let mut sessions = self.sessions();
        self.end(sid, None);
        self.ended.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|(_, by)| *by != Some(sid));
        let held = sessions.current;
        sessions.end(None, |of, _| of == Some(sid));
        if sessions.current != held {
            self.generations.fetch_add(1, Ordering::Relaxed);
        }
        self.keep(&sessions);
    }

    /// Forgets every session at a logout that names none, also for a hand-over whose token is still being
    /// checked.
    pub fn clear_session(&self) {
        let mut sessions = self.sessions();
        self.generations.fetch_add(1, Ordering::Relaxed);
        *sessions = Sessions::default();
        self.keep(&sessions);
    }

    /// Whether the app-server has a browser session.
    pub fn has_session(&self) -> bool {
        self.sessions().current.is_some()
    }

    /// A new app-server connection: remembered for later hand-overs, and given the tokens now.
    pub fn register(&self, tab: u64, tx: UnboundedSender<UpstreamMessage>) {
        let held = self.sessions().current().cloned();
        if let Some(held) = held {
            let _ = tx.send(UpstreamMessage::text(self.login_request(&held.access_token, &held.identity).to_string()));
        }
        self.upstreams.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(tab, tx);
    }

    /// A closed connection.
    pub fn forget(&self, tab: u64) {
        self.upstreams.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&tab);
    }

    /// The answer to the app-server's `account/chatgptAuthTokens/refresh` request `id`: a refresh
    /// at the primary with the session's refresh token, keeping the new set. The primary's answer
    /// changes only the session the refresh started from: a sign-out or a sign-in made while it was
    /// on its way stands. Only a refusal of the token ends the session; an outage leaves it.
    pub async fn refresh_answer(&self, id: Value) -> Value {
        let held = self.sessions().current().cloned();
        let failed = |message: &str| json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32001, "message": message } });
        let Some(started) = held else {
            return failed("No one is signed in to ragon web.");
        };
        let renewal = Renewal { presented: started.next().clone(), asked: None, started };
        let fields = [("grant_type", "refresh_token"), ("refresh_token", renewal.presented.token.as_str()), ("client_id", CLIENT_ID)];
        let (renewed, unchanged) = match self.token(&fields).await {
            Ok((200, set)) => match set.get("access_token").and_then(Value::as_str) {
                Some(access) => {
                    let successor = self.successor(&renewal, set.get("refresh_token").and_then(Value::as_str));
                    (self.adopt(&renewal, access, successor).await, "The new token could not be checked: try again.".to_string())
                }
                None => (self.not_renewed(&renewal, false), "The authentication server sent no token.".to_string()),
            },
            Ok((status, answer)) => (self.not_renewed(&renewal, refuses(status, &answer)), "The session could not be renewed: try again.".to_string()),
            Err(reason) => (self.not_renewed(&renewal, false), reason),
        };
        match renewed {
            Renewed::Token(access) => {
                let identity = &renewal.started.identity;
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "accessToken": access, "chatgptAccountId": identity.user_id, "chatgptPlanType": identity.role },
                })
            }
            Renewed::Ended => failed("The session ended: sign in again."),
            Renewed::Unchecked => failed(&unchanged),
            Renewed::Gone => failed("The session changed while it was renewed."),
        }
    }

    /// The refresh token an answer brought, to be called when the answer arrives: the order of these
    /// calls is the order in which the service issued them. Without a new one the presented one stays.
    fn successor(&self, renewal: &Renewal, refresh: Option<&str>) -> Refresh {
        Refresh {
            token: refresh.unwrap_or(&renewal.presented.token).to_string(),
            step: renewal.presented.step + 1,
            issued: self.issues.fetch_add(1, Ordering::Relaxed) + 1,
        }
    }

    /// Takes a new token set into the session its refresh started from. The refresh token came from
    /// the page and was never checked (checking it spends it), so the account the new set answers
    /// for is checked here, and no token of an unchecked set is handed out.
    async fn adopt(&self, renewal: &Renewal, access: &str, successor: Refresh) -> Renewed {
        let account = self.verify(access).await.map(|identity| identity.user_id);
        let mut sessions = self.sessions();
        let current = sessions.current == Some(renewal.started.generation);
        let renewed = settle(&mut sessions, renewal, access, successor, account);
        self.keep(&sessions);
        // Another browser signed in meanwhile: its session is the app-server's now, this one still its browser's.
        if current { renewed } else { Renewed::Gone }
    }

    /// A refresh that brought no token set. A refusal ends the session when the refused token is
    /// still the one it would present; a session renewed meanwhile answers with its newer token.
    fn not_renewed(&self, renewal: &Renewal, refused: bool) -> Renewed {
        let mut sessions = self.sessions();
        let generation = renewal.started.generation;
        let current = sessions.current == Some(generation);
        let Some(now) = sessions.of(generation) else {
            return Renewed::Gone;
        };
        if refused && now.next().token == renewal.presented.token {
            sessions.drop_one(generation);
            self.keep(&sessions);
            return if current { Renewed::Ended } else { Renewed::Gone };
        }
        if !current {
            return Renewed::Gone;
        }
        if now.access_token != renewal.started.access_token {
            return Renewed::Token(now.access_token.clone());
        }
        Renewed::Unchecked
    }
}

/// Takes a token set whose account was asked (None: it could not be) into the session it renews.
fn settle(sessions: &mut Sessions, renewal: &Renewal, access: &str, successor: Refresh, account: Option<String>) -> Renewed {
    let generation = renewal.started.generation;
    let Some(at) = sessions.held.iter().position(|now| now.generation == generation) else {
        return Renewed::Gone;
    };
    // The one used last goes last.
    sessions.held[at..].rotate_left(1);
    let Some(now) = sessions.held.last_mut() else { return Renewed::Gone };
    let renewed = now.access_token != renewal.started.access_token;
    match account {
        Some(account) if account != now.identity.user_id => {
            if !renewed {
                sessions.drop_one(generation);
                return Renewed::Ended;
            }
        }
        Some(_) => {
            if successor.follows(&now.refresh) {
                // A pending token issued after this one stays the next to present.
                now.pending = now.pending.take().filter(|pending| pending.follows(&successor));
                now.access_token = access.to_string();
                now.refresh = successor;
            }
        }
        None => {
            if successor.follows(now.next()) {
                now.pending = Some(successor);
            }
            if !renewed {
                return Renewed::Unchecked;
            }
        }
    }
    Renewed::Token(now.access_token.clone())
}

/// Said when the accounts service answered neither yes nor no about a token.
const UNCHECKED: &str = "The session could not be checked: try again.";

/// The relay's refusal shape (account.rs), so the page says it in the reader's language.
pub fn unavailable(reason: &str) -> Value {
    json!({ "error": { "code": "accounts_unavailable", "reason": "unreachable", "message": reason } })
}

/// Whether the accounts service refused the refresh token itself (`invalid_request`: there was none
/// to present). Anything else, such as a limit, a 5xx or a proxy's page, says nothing about it.
fn refuses(status: u16, answer: &Value) -> bool {
    matches!(status, 400 | 401) && matches!(answer.get("error").and_then(Value::as_str), Some("invalid_grant" | "invalid_request"))
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn usage_sender_posts_only_the_count_to_loopback() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let stub = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"{\"sessions\":2}") {
                request.push(socket.read_u8().await.unwrap());
            }
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}").await.unwrap();
            String::from_utf8(request).unwrap()
        };
        let report = super::report_sessions(&addr, "sk-ragon-fixture", "opaque-fixture", 2);
        let ((), request) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            tokio::join!(report, stub)
        }).await.unwrap();
        let (head, body) = request.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("POST /internal/usage/web-sessions HTTP/1.1\r\n"));
        assert!(head.contains("\r\nAuthorization: Bearer sk-ragon-fixture\r\n"));
        assert!(head.contains("\r\nX-Ragon-Web-Session: opaque-fixture\r\n"));
        assert_eq!(body, r#"{"sessions":2}"#);
        assert!(!crate::accounts_forward::forwarded("/internal/usage/web-sessions"));
    }

    use super::*;

    #[tokio::test]
    async fn a_framed_answer_is_usable_while_the_connection_stays_open() {
        async fn receive(framing: &'static str) -> Result<Result<(u16, Value), String>, tokio::time::error::Elapsed> {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap().to_string();
            let peer = tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};

                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(socket.read_u8().await.unwrap());
                }
                let body = r#"{"state":"ready"}"#;
                let answer = if framing == "length" {
                    format!("Content-Length: {}\r\n\r\n{body}", body.len())
                } else {
                    format!("Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n", body.len())
                };
                socket.write_all(format!("HTTP/1.1 200 OK\r\n{answer}").as_bytes()).await.unwrap();
                std::future::pending::<()>().await;
            });
            let received = tokio::time::timeout(Duration::from_secs(2), call(&addr, "GET", "/", &[], None)).await;
            peer.abort();
            received
        }

        let (length, chunked) = tokio::join!(receive("length"), receive("chunked"));
        let expected = Ok((200, json!({"state": "ready"})));
        assert_eq!((length.ok(), chunked.ok()), (Some(expected.clone()), Some(expected)));
    }

    /// Tracker #4351. Not on Windows: there a reset also takes what the reader has not read yet.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_answer_that_came_whole_counts_though_the_close_is_a_reset() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        async fn asked(answer: String) -> Result<Option<Identity>, String> {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let login = Login::new(&listener.local_addr().unwrap().to_string());
            let service = async {
                let (mut socket, _) = listener.accept().await.unwrap();
                // One byte of the request stays unread, so the close is a reset.
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r") {
                    request.push(socket.read_u8().await.unwrap());
                }
                socket.write_all(answer.as_bytes()).await.unwrap();
            };
            tokio::join!(login.check("token"), service).0
        }

        let profile = r#"{"username":"ada","user_id":"u1","role":"user"}"#;
        let answer = |length: usize| format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n{profile}");
        for _ in 0..20 {
            assert_eq!(asked(answer(profile.len())).await.unwrap().map(|found| found.user_id).as_deref(), Some("u1"));
        }
        assert!(asked(answer(profile.len() + 1)).await.is_err(), "an answer cut short says nothing");
        assert!(asked("HTTP/1.1 401 Unauthorized\r\n".into()).await.is_err(), "nor does half a head");
    }

    #[test]
    fn bearer_needs_the_scheme_and_a_value() {
        assert_eq!(bearer(Some("Bearer abc ")), Some("abc"));
        assert_eq!(bearer(Some("Bearer ")), None);
        assert_eq!(bearer(Some("Basic abc")), None);
        assert_eq!(bearer(None), None);
    }

    #[test]
    fn only_a_number_of_seconds_in_the_head_is_a_retry_after() {
        assert_eq!(retry_after(b"HTTP/1.1 400 x\r\nRetry-After: 900\r\n\r\n{}").as_deref(), Some("900"));
        assert_eq!(retry_after(b"HTTP/1.1 400 x\r\n\r\nRetry-After: 900\r\n"), None);
        assert_eq!(retry_after(b"HTTP/1.1 400 x\r\nRetry-After: soon\r\n\r\n"), None);
    }

    #[test]
    fn an_invite_redeem_body_trims_the_secret_and_name_but_not_the_password() {
        let body = invite_redeem_body(" ABCD-2345 ", " ann ", " pw ");
        assert_eq!(body, json!({"secret": "ABCD-2345", "username": "ann", "password": " pw "}));
    }

    #[test]
    fn form_fields_are_escaped() {
        assert_eq!(form_encode(&[("a", "x y&z"), ("b", "")]), "a=x%20y%26z&b=");
    }

    /// The profiles `accounts_oauth.py` answers (vectors/users-me.json, checked against the service
    /// by tests/test_accounts_users_me_contract.py): a session JWT and a person's own key carry
    /// `binding_verified: false` and are accepted as the person; only an attested binding key is a
    /// binding; an unattested key in the binding namespace opens nothing.
    #[test]
    fn users_me_profiles_of_every_credential_kind_meet_the_contract() {
        let vectors: Value = serde_json::from_str(include_str!("../vectors/users-me.json")).unwrap();
        let cases = vectors["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 4);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let identity = Identity::from_profile(&case["profile"]);
            assert_eq!(identity.is_some(), case["accepted"].as_bool().unwrap(), "{name}");
            let Some(identity) = identity else { continue };
            assert_eq!(identity.username, case["profile"]["username"].as_str().unwrap(), "{name}");
            assert_eq!(identity.user_id, case["profile"]["user_id"].as_str().unwrap(), "{name}");
            assert_eq!(identity.role, case["profile"]["role"].as_str().unwrap(), "{name}");
            assert_eq!(identity.is_binding(), case["binding"].as_bool().unwrap(), "{name}");
        }
    }

    /// The binding namespace is not provenance: a `bridge-` key whose profile does not say
    /// `binding_verified: true` (absent, false or not a bool) is refused, and the attestation alone
    /// does not make a key outside the namespace a binding.
    #[test]
    fn only_the_attestation_makes_a_binding_and_its_absence_fails_closed() {
        let profile = |extra: Value| {
            let mut base = json!({ "username": "ann", "user_id": "7", "role": "admin" });
            base.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            base
        };
        for unattested in [
            json!({ "key_name": "bridge-0123456789abcdef" }),
            json!({ "key_name": "bridge-0123456789abcdef", "binding_verified": false }),
            json!({ "key_name": "bridge-0123456789abcdef", "binding_verified": "true" }),
            json!({ "key_name": "bridge-0123456789abcdef", "binding_verified": null }),
        ] {
            assert_eq!(Identity::from_profile(&profile(unattested.clone())), None, "{unattested}");
        }
        let plain = Identity::from_profile(&profile(json!({ "key_name": "laptop", "binding_verified": true }))).unwrap();
        assert!(!plain.is_binding());
        let jwt = Identity::from_profile(&profile(json!({ "binding_verified": true }))).unwrap();
        assert!(!jwt.is_binding());
        let older = Identity::from_profile(&profile(json!({}))).unwrap();
        assert!(!older.is_binding() && older.key_name.is_none(), "a JWT's profile without the field is still the person");
    }
}

impl Login {
    /// Whether `value` answers one of the `account/login/start` requests sent here (removing it).
    pub fn take_login_answer(&self, value: &Value) -> bool {
        if value.get("method").is_some() {
            return false;
        }
        let Some(id) = value.get("id").and_then(Value::as_i64) else {
            return false;
        };
        self.sent.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&id)
    }
}
