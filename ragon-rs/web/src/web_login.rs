//! The browser sign-in of `ragon web` (specs/DREAMFERENCE_AUTH.md §5.8, §14.4).
//!
//! `ragon web` has no accounts of its own. The login page signs in with the primary's `/oauth/token`
//! password grant (through this server, so the page stays same-origin) and keeps the JWT in the
//! browser's local storage. This module forwards the page's calls to the accounts service on
//! loopback, checks a Bearer JWT with the service's own `/ragon/v1/users/me`, and holds the
//! browser session's tokens for the app-server: handed over with `chatgptAuthTokens`, refreshed
//! when the app-server sends `account/chatgptAuthTokens/refresh`.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::mpsc::UnboundedSender;
use tokio_tungstenite::tungstenite::Message as UpstreamMessage;

use crate::relay::next_internal_id;

/// The accounts service on loopback (`ports.py` ACCOUNTS_PORT).
pub const ACCOUNTS_ADDR: &str = "127.0.0.1:18100";

/// The OAuth client id of the browser page.
pub const CLIENT_ID: &str = "ragon-web";

/// How long a verified Bearer is trusted before the service is asked again.
const VERIFIED_FOR: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);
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
}

/// The name prefix of the key the primary mints for a chat or phone binding (AUTH §14.1;
/// `dreamference/accounts/accounts_bindings.py` `KEY_PREFIX`).
pub const BINDING_KEY_PREFIX: &str = "bridge-";

impl Identity {
    /// Whether the credential is a bridge's binding key: the caller is a phone bridge, held to the
    /// phone-bridge limits, never a person's browser or terminal.
    pub fn is_binding(&self) -> bool {
        self.key_name.as_deref().is_some_and(|name| name.starts_with(BINDING_KEY_PREFIX))
    }

    fn from_profile(profile: &Value) -> Option<Identity> {
        let username = profile.get("username")?.as_str()?.to_string();
        let user_id = match profile.get("user_id").or_else(|| profile.get("id")) {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Number(number)) => number.to_string(),
            _ => username.clone(),
        };
        let role = profile.get("role").and_then(Value::as_str).unwrap_or("user").to_string();
        let key_name = profile.get("key_name").and_then(Value::as_str).map(str::to_string);
        Some(Identity { user_id, username, role, key_name })
    }
}

/// The tokens of the browser session the app-server works under.
#[derive(Clone, Debug)]
struct Handoff {
    access_token: String,
    refresh_token: String,
    identity: Identity,
}

/// The sign-in state of one `ragon web`.
pub struct Login {
    addr: String,
    handoff: Mutex<Option<Handoff>>,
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
    let mut stream = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
        Ok(Ok(stream)) => stream,
        _ => return Err("the accounts service is not reachable".to_string()),
    };
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAccept: application/json\r\n");
    for (name, value) in headers {
        if value.contains(['\r', '\n']) {
            return Err("bad header".to_string());
        }
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    let payload = body.map(|(_, text)| text).unwrap_or("");
    if let Some((content_type, _)) = body {
        head.push_str(&format!("Content-Type: {content_type}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\n\r\n", payload.len()));
    let exchange = async {
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(payload.as_bytes()).await?;
        let mut raw = Vec::new();
        (&mut stream).take(MAX_ANSWER_BYTES).read_to_end(&mut raw).await?;
        Ok::<_, std::io::Error>(raw)
    };
    let raw = match tokio::time::timeout(ANSWER_TIMEOUT, exchange).await {
        Ok(Ok(raw)) => raw,
        _ => return Err("the accounts service did not answer".to_string()),
    };
    let (status, body) = crate::sidecars::parse_response(&raw)?;
    Ok((status, serde_json::from_slice(&body).unwrap_or(Value::Null)))
}

impl Login {
    pub fn new(addr: &str) -> Login {
        Login { addr: addr.to_string(), handoff: Mutex::new(None), verified: Mutex::new(HashMap::new()), upstreams: Mutex::new(HashMap::new()), sent: Mutex::new(Default::default()) }
    }

    /// The service's answer to a grant at `/oauth/token`, passed on unchanged.
    pub async fn token(&self, fields: &[(&str, &str)]) -> Result<(u16, Value), String> {
        call(&self.addr, "POST", "/oauth/token", &[], Some(("application/x-www-form-urlencoded", &form_encode(fields)))).await
    }

    /// A call to the service on behalf of the signed-in user.
    pub async fn as_user(&self, method: &str, path: &str, token: &str, body: Option<&Value>) -> Result<(u16, Value), String> {
        let bearer = format!("Bearer {token}");
        let text = body.map(Value::to_string);
        call(&self.addr, method, path, &[("Authorization", &bearer)], text.as_deref().map(|text| ("application/json", text))).await
    }

    /// Who the Bearer JWT is, asked of the service (so revoked sessions stop at once, after at most
    /// the short cache). None when the service refuses it or cannot be reached: it opens nothing.
    pub async fn verify(&self, token: &str) -> Option<Identity> {
        let key = crate::auth::sha256_hex(token);
        {
            let mut verified = self.verified.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            verified.retain(|_, (when, _)| when.elapsed() < VERIFIED_FOR);
            if let Some((_, identity)) = verified.get(&key) {
                return Some(identity.clone());
            }
        }
        let (status, profile) = self.as_user("GET", "/ragon/v1/users/me", token, None).await.ok()?;
        if status != 200 {
            return None;
        }
        let identity = Identity::from_profile(&profile)?;
        self.verified.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, (Instant::now(), identity.clone()));
        Some(identity)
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

    /// Keeps the browser session's tokens and hands them to every app-server connection.
    /// Returns how many connections were told.
    pub fn set_session(&self, access_token: &str, refresh_token: &str, identity: Identity) -> usize {
        *self.handoff.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(Handoff { access_token: access_token.to_string(), refresh_token: refresh_token.to_string(), identity: identity.clone() });
        let mut told = 0;
        for tx in self.upstreams.lock().unwrap_or_else(std::sync::PoisonError::into_inner).values() {
            if tx.send(UpstreamMessage::text(self.login_request(access_token, &identity).to_string())).is_ok() {
                told += 1;
            }
        }
        told
    }

    /// Forgets the session at logout.
    pub fn clear_session(&self) {
        *self.handoff.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    /// Whether a browser session is held.
    pub fn has_session(&self) -> bool {
        self.handoff.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some()
    }

    /// A new app-server connection: remembered for later hand-overs, and given the tokens now.
    pub fn register(&self, tab: u64, tx: UnboundedSender<UpstreamMessage>) {
        let held = self.handoff.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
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
    /// at the primary with the session's refresh token, keeping the new set.
    pub async fn refresh_answer(&self, id: Value) -> Value {
        let held = self.handoff.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let failed = |message: &str| json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32001, "message": message } });
        let Some(held) = held else {
            return failed("No one is signed in to ragon web.");
        };
        let fields = [("grant_type", "refresh_token"), ("refresh_token", held.refresh_token.as_str()), ("client_id", CLIENT_ID)];
        let set = match self.token(&fields).await {
            Ok((200, set)) => set,
            Ok(_) => {
                self.clear_session();
                return failed("The session ended: sign in again.");
            }
            Err(reason) => return failed(&reason),
        };
        let Some(access) = set.get("access_token").and_then(Value::as_str) else {
            return failed("The authentication server sent no token.");
        };
        let refresh = set.get("refresh_token").and_then(Value::as_str).unwrap_or(&held.refresh_token);
        *self.handoff.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(Handoff { access_token: access.to_string(), refresh_token: refresh.to_string(), identity: held.identity.clone() });
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "accessToken": access, "chatgptAccountId": held.identity.user_id, "chatgptPlanType": held.identity.role },
        })
    }
}

/// How long a phone tap waits for the person's tap, in seconds.
pub const TAP_LIFETIME: u64 = 120;
/// How long a passed second step holds for one session at most, in seconds (the idle lock ends
/// it sooner).
pub const PASS_LIFETIME: u64 = 12 * 60 * 60;
/// The JWT claim that carries the session id (`accounts_jwt.py` `RAGON_AUTH_CLAIM`).
const SESSION_CLAIM: &str = "https://ragon.dev/auth";

/// Sends the phone tap's question to the admin's paired phone. The phone bridges run on the
/// primary (bridges-on-primary spec); until that row wires itself in here, nothing is sent and
/// the page shows the tap greyed.
pub trait PhoneTap: Send + Sync {
    /// Whether a tap can reach `user_id`'s phone at all (the page greys the button when not).
    fn available(&self, user_id: &str) -> bool;
    /// Asks the phone to approve `challenge`; false when nothing could be sent.
    fn send(&self, user_id: &str, username: &str, challenge: &str) -> bool;
}

/// No phone bridge on this primary.
pub struct NoPhone;

impl PhoneTap for NoPhone {
    fn available(&self, _user_id: &str) -> bool {
        false
    }

    fn send(&self, _user_id: &str, _username: &str, _challenge: &str) -> bool {
        false
    }
}

/// Where a phone tap stands when the page asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapState {
    /// Sent, not tapped yet.
    Waiting,
    /// Tapped: the second step passed, and the tap is spent.
    Approved,
    /// Unknown, expired, already used or another session's.
    Gone,
}

struct Tap {
    user_id: String,
    session: String,
    created: u64,
    approved: bool,
}

/// The second sign-in step on the primary (ADMIN_UI RQ-36.1, RQ-36.2): which sessions passed it,
/// and the phone taps waiting. Kept in memory only, so a restart asks again. A pass belongs to one
/// session (the JWT's `sid`), never to the user: another browser signed in as the same admin asks
/// again. A tap is bound to the session that asked for it, approved at most once, taken at most
/// once, and dead after [`TAP_LIFETIME`].
pub struct SecondStep {
    passed: Mutex<HashMap<(String, String), u64>>,
    taps: Mutex<HashMap<String, Tap>>,
    phone: std::sync::RwLock<std::sync::Arc<dyn PhoneTap>>,
}

impl Default for SecondStep {
    fn default() -> SecondStep {
        SecondStep::new()
    }
}

impl SecondStep {
    pub fn new() -> SecondStep {
        SecondStep { passed: Mutex::new(HashMap::new()), taps: Mutex::new(HashMap::new()), phone: std::sync::RwLock::new(std::sync::Arc::new(NoPhone)) }
    }

    /// The phone seam: the bridges' row at start-up, and tests.
    pub fn set_phone(&self, phone: std::sync::Arc<dyn PhoneTap>) {
        *self.phone.write().unwrap_or_else(std::sync::PoisonError::into_inner) = phone;
    }

    /// The phone seam in use.
    pub fn phone(&self) -> std::sync::Arc<dyn PhoneTap> {
        self.phone.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// Whether `session` of `user_id` passed the second step and the pass still holds at `now`.
    pub fn passed(&self, user_id: &str, session: &str, now: u64) -> bool {
        let mut passed = self.passed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        passed.retain(|_, when| now.saturating_sub(*when) < PASS_LIFETIME);
        passed.contains_key(&(user_id.to_string(), session.to_string()))
    }

    /// Records a passed second step for one session.
    pub fn pass(&self, user_id: &str, session: &str, now: u64) {
        self.passed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert((user_id.to_string(), session.to_string()), now);
    }

    /// Ends the passes and taps of `user_id` made before `since` (the idle lock began then: the
    /// next Admin request over the overlay asks the second step again; one passed after it holds).
    pub fn forget_before(&self, user_id: &str, since: u64) {
        self.passed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|(user, _), when| user != user_id || *when >= since);
        self.taps.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|_, tap| tap.user_id != user_id || tap.created >= since);
    }

    /// Ends every pass and tap of `user_id` (the second step was removed).
    pub fn forget_user(&self, user_id: &str) {
        self.passed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|(user, _), _| user != user_id);
        self.taps.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|_, tap| tap.user_id != user_id);
    }

    /// A new tap for `session` of `user_id`, replacing any the same session had: its challenge.
    pub fn open_tap(&self, user_id: &str, session: &str, now: u64) -> String {
        let challenge = crate::auth::random_hex(16);
        let mut taps = self.taps.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        taps.retain(|_, tap| now.saturating_sub(tap.created) < TAP_LIFETIME && !(tap.user_id == user_id && tap.session == session));
        taps.insert(challenge.clone(), Tap { user_id: user_id.to_string(), session: session.to_string(), created: now, approved: false });
        challenge
    }

    /// The phone's tap on `challenge`, by the bridge acting for `user_id` (its binding key's user):
    /// true when it approved a live tap of that same user that no one had approved before.
    pub fn approve_tap(&self, challenge: &str, user_id: &str, now: u64) -> bool {
        let mut taps = self.taps.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match taps.get_mut(challenge) {
            Some(tap) if tap.user_id == user_id && !tap.approved && now.saturating_sub(tap.created) < TAP_LIFETIME => {
                tap.approved = true;
                true
            }
            _ => false,
        }
    }

    /// The page asks about its tap: an approved one is spent here, so it passes exactly once.
    pub fn take_tap(&self, challenge: &str, user_id: &str, session: &str, now: u64) -> TapState {
        let mut taps = self.taps.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(tap) = taps.get(challenge) else { return TapState::Gone };
        if tap.user_id != user_id || tap.session != session {
            return TapState::Gone;
        }
        if now.saturating_sub(tap.created) >= TAP_LIFETIME {
            taps.remove(challenge);
            return TapState::Gone;
        }
        if !tap.approved {
            return TapState::Waiting;
        }
        taps.remove(challenge);
        TapState::Approved
    }
}

/// The session id inside a JWT the accounts service already verified (`sid` of the Ragon claim);
/// empty when there is none, so such a token's pass is the user's single sessionless one.
pub fn session_of(token: &str) -> String {
    let claims = token
        .split('.')
        .nth(1)
        .and_then(crate::telegram_app::base64url_decode)
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    match claims.as_ref().and_then(|claims| claims.get(SESSION_CLAIM)?.get("sid")) {
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_needs_the_scheme_and_a_value() {
        assert_eq!(bearer(Some("Bearer abc ")), Some("abc"));
        assert_eq!(bearer(Some("Bearer ")), None);
        assert_eq!(bearer(Some("Basic abc")), None);
        assert_eq!(bearer(None), None);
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

    #[test]
    fn a_pass_belongs_to_one_session_and_ends_with_the_idle_lock() {
        let step = SecondStep::new();
        step.pass("u1", "7", 100);
        assert!(step.passed("u1", "7", 101));
        assert!(!step.passed("u1", "8", 101));
        assert!(!step.passed("u2", "7", 101));
        assert!(!step.passed("u1", "7", 100 + PASS_LIFETIME));
        step.pass("u1", "7", 200);
        step.pass("u1", "8", 300);
        step.forget_before("u1", 250);
        assert!(!step.passed("u1", "7", 301));
        assert!(step.passed("u1", "8", 301), "a pass after the lock began holds");
    }

    #[test]
    fn a_tap_is_approved_once_taken_once_and_expires() {
        let step = SecondStep::new();
        let tap = step.open_tap("u1", "7", 1000);
        assert_eq!(step.take_tap(&tap, "u1", "7", 1001), TapState::Waiting);
        assert!(!step.approve_tap(&tap, "u2", 1002), "another user's phone cannot approve it");
        assert!(step.approve_tap(&tap, "u1", 1002));
        assert!(!step.approve_tap(&tap, "u1", 1003), "a second tap does nothing");
        assert_eq!(step.take_tap(&tap, "u1", "8", 1003), TapState::Gone, "another session cannot take it");
        assert_eq!(step.take_tap(&tap, "u1", "7", 1003), TapState::Approved);
        assert_eq!(step.take_tap(&tap, "u1", "7", 1004), TapState::Gone, "single use");

        let late = step.open_tap("u1", "7", 2000);
        assert!(!step.approve_tap(&late, "u1", 2000 + TAP_LIFETIME));
        let approved = step.open_tap("u1", "7", 3000);
        assert!(step.approve_tap(&approved, "u1", 3001));
        assert_eq!(step.take_tap(&approved, "u1", "7", 3000 + TAP_LIFETIME), TapState::Gone, "an approved tap expires too");
        let first = step.open_tap("u1", "7", 4000);
        let second = step.open_tap("u1", "7", 4001);
        assert_eq!(step.take_tap(&first, "u1", "7", 4002), TapState::Gone, "a new tap replaces the session's old one");
        assert_eq!(step.take_tap(&second, "u1", "7", 4002), TapState::Waiting);
        assert!(!NoPhone.available("u1") && !NoPhone.send("u1", "ann", &second));
    }

    #[test]
    fn the_session_is_read_from_the_ragon_claim() {
        // The payloads `{"https://ragon.dev/auth":{"sid":42}}` and `{"sid":42}`, base64url.
        assert_eq!(session_of("e30.eyJodHRwczovL3JhZ29uLmRldi9hdXRoIjp7InNpZCI6NDJ9fQ.sig"), "42");
        assert_eq!(session_of("e30.eyJzaWQiOjQyfQ.sig"), "");
        assert_eq!(session_of("not a jwt"), "");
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
