//! The public listener's relay binding (PW-60, PW10 review fix): a `/ws` tab opened on the public
//! name is bound to the verified account that signed in, not to the node's shared internal
//! session. The account owns the threads its tabs start; it may attach to, steer, interrupt or
//! answer approvals of only those; its thread lists show only those; and its open sockets and
//! running turns count against the per-account caps of the limiter (PUBLIC_WEB §8). Every
//! refusal here is fail closed: an unknown thread, a full table and a missing account all refuse.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::sync::Notify;

/// The per-account caps the relay counts against (the sign-in service's limiter).
pub trait Caps: Send + Sync {
    /// A socket opened for `account`; `Ok(Some(id))` names the oldest socket to close, `Err` refuses.
    fn ws_open(&self, account: &str, id: u64) -> Result<Option<u64>, ()>;
    fn ws_close(&self, account: &str, id: u64);
    /// False when the account is at its running turns.
    fn turn_start(&self, account: &str) -> bool;
    fn turn_end(&self, account: &str);
}

/// The most threads the node remembers an owner for; past it a new thread is refused.
const MAX_OWNED: usize = 100_000;

/// Which account owns which thread, and the close signal of each public socket.
#[derive(Default)]
pub struct PublicRelay {
    owners: Mutex<HashMap<String, String>>,
    stops: Mutex<HashMap<u64, Arc<Notify>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn key(account: &str) -> String {
    account.trim().to_ascii_lowercase()
}

impl PublicRelay {
    pub fn owns(&self, thread: &str, account: &str) -> bool {
        lock(&self.owners).get(thread).is_some_and(|owner| *owner == key(account))
    }

    pub fn has_room(&self) -> bool {
        lock(&self.owners).len() < MAX_OWNED
    }

    /// Records `account` as the owner of a thread it just opened; false when another account has it.
    pub fn claim(&self, thread: &str, account: &str) -> bool {
        let mut owners = lock(&self.owners);
        if owners.len() >= MAX_OWNED && !owners.contains_key(thread) {
            return false;
        }
        owners.entry(thread.to_string()).or_insert_with(|| key(account)) == &key(account)
    }
}

/// What one public tab carries: the verified account and the caps it counts against.
#[derive(Clone)]
pub struct Binding {
    pub account: String,
    pub caps: Arc<dyn Caps>,
    pub tab: u64,
}

impl Binding {
    /// Opens the tab's socket against the account's cap: the signal that closes it when it is the
    /// oldest at the limit, or None when the cap table refuses.
    pub fn open(&self, relay: &PublicRelay) -> Option<Arc<Notify>> {
        let mine = Arc::new(Notify::new());
        lock(&relay.stops).insert(self.tab, mine.clone());
        match self.caps.ws_open(&self.account, self.tab) {
            Ok(evict) => {
                if let Some(old) = evict.and_then(|id| lock(&relay.stops).remove(&id)) {
                    old.notify_one();
                }
                Some(mine)
            }
            Err(()) => {
                lock(&relay.stops).remove(&self.tab);
                None
            }
        }
    }

    pub fn close(&self, relay: &PublicRelay) {
        lock(&relay.stops).remove(&self.tab);
        self.caps.ws_close(&self.account, self.tab);
    }
}

/// The thread a request names, whatever the field: `threadId` (and the older `conversationId`).
pub fn thread_of(message: &Value) -> Option<&str> {
    message
        .pointer("/params/threadId")
        .or_else(|| message.pointer("/params/conversationId"))
        .and_then(Value::as_str)
}

/// Why a public account's request is refused, or None. `message` is the vetted request.
pub fn refuse(relay: &PublicRelay, account: &str, message: &Value) -> Option<&'static str> {
    let method = message.get("method").and_then(Value::as_str)?;
    let params = message.get("params");
    if params.is_some_and(|p| p.get("path").is_some() || p.get("history").is_some()) && method == "thread/resume" {
        return Some("A session is attached by its id on this page.");
    }
    if matches!(method, "thread/resume" | "thread/fork") && thread_of(message).is_none() {
        return Some("A session is named by its id on this page.");
    }
    match thread_of(message) {
        Some(thread) if !relay.owns(thread, account) => Some("That session is not yours."),
        None if params.is_some_and(|p| p.get("threadId").is_some() || p.get("conversationId").is_some()) => {
            Some("That session is not yours.")
        }
        _ => None,
    }
}

/// Keeps only the threads `account` owns in a `thread/list` style answer's `data`.
pub fn filter_list(relay: &PublicRelay, account: &str, value: &mut Value) {
    if let Some(data) = value.pointer_mut("/result/data").and_then(Value::as_array_mut) {
        data.retain(|item| {
            let id = item.as_str().or_else(|| item.get("id").and_then(Value::as_str));
            id.is_some_and(|id| relay.owns(id, account))
        });
    }
}

/// The `ragon-csrf.<token>` subprotocol a WebSocket upgrade offered, to be echoed back: a browser
/// fails a socket whose offered subprotocol the server does not select.
pub fn offered_csrf_protocol(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get_all(axum::http::header::SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .find(|p| p.starts_with(crate::public_signin::CSRF_SUBPROTOCOL))
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_thread_belongs_to_the_account_that_opened_it_and_to_no_other() {
        let relay = PublicRelay::default();
        assert!(relay.claim("t1", "Ann"));
        assert!(relay.owns("t1", "ann"));
        assert!(!relay.owns("t1", "bob"));
        assert!(!relay.claim("t1", "bob"));
        assert!(!relay.owns("t2", "ann"), "an unknown thread is nobody's");
    }

    #[test]
    fn a_request_naming_a_thread_the_account_does_not_own_is_refused() {
        let relay = PublicRelay::default();
        relay.claim("t1", "ann");
        let on = |m: &str, p: Value| json!({ "id": 1, "method": m, "params": p });
        assert!(refuse(&relay, "ann", &on("turn/interrupt", json!({ "threadId": "t1" }))).is_none());
        assert!(refuse(&relay, "bob", &on("turn/interrupt", json!({ "threadId": "t1" }))).is_some());
        assert!(refuse(&relay, "bob", &on("thread/resume", json!({ "threadId": "t9" }))).is_some());
        assert!(refuse(&relay, "ann", &on("thread/resume", json!({ "path": "/x" }))).is_some());
        assert!(refuse(&relay, "ann", &on("thread/resume", json!({ "threadId": 7 }))).is_some(), "a malformed id is refused");
        assert!(refuse(&relay, "bob", &on("thread/list", json!({ "limit": 3 }))).is_none());
        assert!(refuse(&relay, "bob", &json!({ "id": "ap-1", "result": {} })).is_none(), "answers are judged by the tab's pending set");
    }

    #[test]
    fn a_list_keeps_only_the_accounts_threads() {
        let relay = PublicRelay::default();
        relay.claim("a", "ann");
        relay.claim("b", "bob");
        let mut answer = json!({ "result": { "data": [{ "id": "a" }, { "id": "b" }, { "id": "c" }, {}] } });
        filter_list(&relay, "ann", &mut answer);
        assert_eq!(answer["result"]["data"], json!([{ "id": "a" }]));
    }

    #[test]
    fn the_offered_token_subprotocol_is_found_for_the_answer() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("sec-websocket-protocol", "chat, ragon-csrf.abc".parse().unwrap());
        assert_eq!(offered_csrf_protocol(&headers).as_deref(), Some("ragon-csrf.abc"));
        assert_eq!(offered_csrf_protocol(&axum::http::HeaderMap::new()), None);
    }
}
