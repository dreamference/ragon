//! The public listener's relay binding (PW-60, PW10 review fix): a `/ws` tab opened on the public
//! name is bound to the verified account that signed in, not to the node's shared internal
//! session. The account owns the threads its tabs start; it may attach to, steer, interrupt or
//! answer approvals of only those; its thread lists show only those; and its open sockets and
//! running turns count against the per-account caps of the limiter (PUBLIC_WEB §8). Every
//! refusal here is fail closed: an unknown thread, a full table and a missing account all refuse.
//!
//! Ownership is durable: each claim is appended to a file in the node's private state folder
//! before the page learns the thread's id, and the file is read again at start, so a restart
//! loses no account's list. A thread no public account claimed (one started on the LAN, say) is
//! nobody's here. A file that is too large, is not a plain file or cannot be written leaves the
//! public side owning nothing and refusing every new claim.
//!
//! Running turns are counted per account and thread here, not per tab: a closed tab does not end
//! the node's turn, so the count is given back only by the turn's own `turn/completed`, by a
//! refused start, or by a `thread/turns/list` answer that shows none running.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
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

/// The claims file's name in the node's private state folder.
pub const OWNERS_FILE: &str = "public-thread-owners.jsonl";

/// The largest owners file read at start; a larger one is not trusted at all.
const OWNERS_FILE_MAX: u64 = 16 << 20;

/// The longest thread id or account name a claim may carry (a longer one is refused).
const NAME_MAX: usize = 256;

/// A turn counted against an account; `counted` is false for one adopted while the account was
/// already at its cap (it was never counted, so its end gives nothing back).
struct Running {
    account: String,
    caps: Arc<dyn Caps>,
    counted: bool,
}

/// Which account owns which thread, the running turns each account is counted for, and the close
/// signal of each public socket.
#[derive(Default)]
pub struct PublicRelay {
    owners: Mutex<HashMap<String, String>>,
    stops: Mutex<HashMap<u64, Arc<Notify>>>,
    running: Mutex<HashMap<String, Running>>,
    /// Where claims are kept; None keeps them in memory only (tests).
    file: Option<PathBuf>,
    /// The file could not be trusted: nothing is owned and no claim is taken.
    sealed: bool,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The name an account counts under: the sign-in service's own key, so the two never differ.
fn key(account: &str) -> String {
    crate::public_limits::name_key(account)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Claim {
    thread: String,
    account: String,
}

impl PublicRelay {
    /// A relay whose claims live in `file`, loaded now. A missing file is an empty table; a file
    /// that is a link, not a plain file, larger than [`OWNERS_FILE_MAX`] or unreadable seals the
    /// relay. A line that is not a claim is skipped (its thread is then nobody's), and the first
    /// claim of a thread wins.
    pub fn durable(file: &Path) -> PublicRelay {
        let mut relay = PublicRelay { file: Some(file.to_path_buf()), ..PublicRelay::default() };
        match read_claims(file) {
            Ok(owners) => *lock(&relay.owners) = owners,
            Err(()) => relay.sealed = true,
        }
        relay
    }

    /// Whether the claims file could not be trusted.
    pub fn is_sealed(&self) -> bool {
        self.sealed
    }

    pub fn owns(&self, thread: &str, account: &str) -> bool {
        lock(&self.owners).get(thread).is_some_and(|owner| *owner == key(account))
    }

    pub fn has_room(&self) -> bool {
        !self.sealed && lock(&self.owners).len() < MAX_OWNED
    }

    /// Records `account` as the owner of a thread it just opened, durably; false when another
    /// account has it, when the table is full or sealed, or when the record could not be written
    /// (then nothing is owned).
    pub fn claim(&self, thread: &str, account: &str) -> bool {
        let who = key(account);
        if self.sealed || thread.is_empty() || thread.len() > NAME_MAX || who.is_empty() || who.len() > NAME_MAX {
            return false;
        }
        let mut owners = lock(&self.owners);
        if let Some(owner) = owners.get(thread) {
            return *owner == who;
        }
        if owners.len() >= MAX_OWNED {
            return false;
        }
        if let Some(file) = &self.file
            && append_claim(file, thread, &who).is_err()
        {
            return false;
        }
        owners.insert(thread.to_string(), who);
        true
    }

    /// Counts a turn of `thread` against `account`. Ok(true): newly counted; Ok(false): already
    /// counted (a second start on a running thread adds nothing); Err: the account is at its cap
    /// or the thread's turn is counted for another account.
    pub fn turn_begin(&self, thread: &str, account: &str, caps: &Arc<dyn Caps>) -> Result<bool, String> {
        let who = key(account);
        let mut running = lock(&self.running);
        if let Some(r) = running.get(thread) {
            return if r.account == who { Ok(false) } else { Err("That session is not yours.".to_string()) };
        }
        if !caps.turn_start(&who) {
            return Err("This account is at its running turns.".to_string());
        }
        running.insert(thread.to_string(), Running { account: who, caps: caps.clone(), counted: true });
        Ok(true)
    }

    /// A turn of `thread` ended for `account`: gives its count back once, whichever tab says so.
    pub fn turn_end(&self, thread: &str, account: &str) -> bool {
        let who = key(account);
        let mut running = lock(&self.running);
        if running.get(thread).is_none_or(|r| r.account != who) {
            return false;
        }
        if let Some(r) = running.remove(thread)
            && r.counted
        {
            r.caps.turn_end(&r.account);
        }
        true
    }

    /// Whether a turn of `thread` is counted for `account` (tests).
    pub fn turn_counted(&self, thread: &str, account: &str) -> bool {
        lock(&self.running).get(thread).is_some_and(|r| r.account == key(account))
    }

    /// The answer to a `thread/turns/list` (newest turn first) a tab asked for `thread`: when the
    /// newest turn runs, the account is counted for it (a node that restarted lost its counts);
    /// when none runs, a count it still holds is given back. An answer that says neither (an error,
    /// no list, no status) changes nothing: a count is never dropped on a guess.
    pub fn reconcile(&self, thread: &str, account: &str, caps: &Arc<dyn Caps>, answer: &Value) {
        if answer.get("error").is_some() || !self.owns(thread, account) {
            return;
        }
        let Some(data) = answer.pointer("/result/data").and_then(Value::as_array) else { return };
        match data.first().map(|turn| turn.get("status").and_then(Value::as_str)) {
            Some(Some("inProgress")) => {
                let who = key(account);
                let mut running = lock(&self.running);
                if !running.contains_key(thread) {
                    let counted = caps.turn_start(&who);
                    running.insert(thread.to_string(), Running { account: who, caps: caps.clone(), counted });
                }
            }
            None | Some(Some(_)) => {
                self.turn_end(thread, account);
            }
            Some(None) => {}
        }
    }
}

/// Every claim of `file`, or Err when the file cannot be trusted.
fn read_claims(file: &Path) -> Result<HashMap<String, String>, ()> {
    use std::io::Read;
    let opened = open_plain(std::fs::OpenOptions::new().read(true), file);
    let opened = match opened {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(_) => return Err(()),
    };
    let meta = opened.metadata().map_err(|_| ())?;
    if !meta.is_file() || meta.len() > OWNERS_FILE_MAX {
        return Err(());
    }
    let mut bytes = Vec::new();
    opened.take(OWNERS_FILE_MAX + 1).read_to_end(&mut bytes).map_err(|_| ())?;
    if bytes.len() as u64 > OWNERS_FILE_MAX {
        return Err(());
    }
    let mut owners = HashMap::new();
    for line in String::from_utf8_lossy(&bytes).lines() {
        if let Ok(claim) = serde_json::from_str::<Claim>(line)
            && !claim.thread.is_empty()
            && claim.thread.len() <= NAME_MAX
            && owners.len() < MAX_OWNED
        {
            owners.entry(claim.thread).or_insert(key(&claim.account));
        }
    }
    Ok(owners)
}

/// Opens `file` without following a link at its last component.
fn open_plain(options: &std::fs::OpenOptions, file: &Path) -> std::io::Result<std::fs::File> {
    let mut options = options.clone();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    options.open(file)
}

/// Appends one claim line (0600, no link followed) and syncs it before returning.
fn append_claim(file: &Path, thread: &str, account: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut out = open_plain(&options, file)?;
    if !out.metadata()?.is_file() {
        return Err(std::io::Error::other("the owners file is not a plain file"));
    }
    let mut line = serde_json::to_string(&Claim { thread: thread.to_string(), account: account.to_string() }).map_err(std::io::Error::other)?;
    line.push('\n');
    out.write_all(line.as_bytes())?;
    out.sync_data()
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

/// Every thread an event from the node names, whatever shape it uses: `threadId` or the older
/// `conversationId` at any depth of its params, a `thread` object's `id` (as `thread/started`
/// carries it), a turn's or item's own `threadId`. None when a name is not a text (it cannot be
/// judged, so the event is not delivered). An event naming no thread (an account notice) gives an
/// empty list.
pub fn event_threads(event: &Value) -> Option<Vec<&str>> {
    fn walk<'a>(value: &'a Value, depth: usize, out: &mut Vec<&'a str>) -> Option<()> {
        if depth > 12 {
            return None;
        }
        match value {
            Value::Object(map) => {
                for (name, inner) in map {
                    match name.as_str() {
                        "threadId" | "conversationId" | "thread_id" => out.push(inner.as_str()?),
                        "thread" if inner.is_object() => out.push(inner.get("id")?.as_str()?),
                        "thread" if inner.is_string() => out.push(inner.as_str()?),
                        _ => {}
                    }
                    walk(inner, depth + 1, out)?;
                }
            }
            Value::Array(items) => {
                for inner in items {
                    walk(inner, depth + 1, out)?;
                }
            }
            _ => {}
        }
        Some(())
    }
    let mut ids = Vec::new();
    if let Some(params) = event.get("params") {
        walk(params, 0, &mut ids)?;
    }
    Some(ids)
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Caps that count running turns against a limit of two, as the limiter's default does.
    #[derive(Default)]
    struct Counting {
        started: AtomicUsize,
        ended: AtomicUsize,
    }

    impl Caps for Counting {
        fn ws_open(&self, _: &str, _: u64) -> Result<Option<u64>, ()> {
            Ok(None)
        }
        fn ws_close(&self, _: &str, _: u64) {}
        fn turn_start(&self, _: &str) -> bool {
            if self.started.load(Ordering::SeqCst) - self.ended.load(Ordering::SeqCst) >= 2 {
                return false;
            }
            self.started.fetch_add(1, Ordering::SeqCst);
            true
        }
        fn turn_end(&self, _: &str) {
            self.ended.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pr-owners-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_thread_belongs_to_the_account_that_opened_it_and_to_no_other() {
        let relay = PublicRelay::default();
        assert!(relay.claim("t1", "Account-A"));
        assert!(relay.owns("t1", "account-a"));
        assert!(!relay.owns("t1", "account-b"));
        assert!(!relay.claim("t1", "account-b"));
        assert!(!relay.owns("t2", "account-a"), "an unknown thread is nobody's");
    }

    #[test]
    fn a_request_naming_a_thread_the_account_does_not_own_is_refused() {
        let relay = PublicRelay::default();
        relay.claim("t1", "account-a");
        let on = |m: &str, p: Value| json!({ "id": 1, "method": m, "params": p });
        assert!(refuse(&relay, "account-a", &on("turn/interrupt", json!({ "threadId": "t1" }))).is_none());
        assert!(refuse(&relay, "account-b", &on("turn/interrupt", json!({ "threadId": "t1" }))).is_some());
        assert!(refuse(&relay, "account-b", &on("thread/resume", json!({ "threadId": "t9" }))).is_some());
        assert!(refuse(&relay, "account-a", &on("thread/resume", json!({ "path": "/x" }))).is_some());
        assert!(refuse(&relay, "account-a", &on("thread/resume", json!({ "threadId": 7 }))).is_some(), "a malformed id is refused");
        assert!(refuse(&relay, "account-b", &on("thread/list", json!({ "limit": 3 }))).is_none());
        assert!(refuse(&relay, "account-b", &json!({ "id": "ap-1", "result": {} })).is_none(), "answers are judged by the tab's pending set");
    }

    #[test]
    fn a_list_keeps_only_the_accounts_threads() {
        let relay = PublicRelay::default();
        relay.claim("a", "account-a");
        relay.claim("b", "account-b");
        let mut answer = json!({ "result": { "data": [{ "id": "a" }, { "id": "b" }, { "id": "c" }, {}] } });
        filter_list(&relay, "account-a", &mut answer);
        assert_eq!(answer["result"]["data"], json!([{ "id": "a" }]));
    }

    #[test]
    fn the_offered_token_subprotocol_is_found_for_the_answer() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("sec-websocket-protocol", "chat, ragon-csrf.abc".parse().unwrap());
        assert_eq!(offered_csrf_protocol(&headers).as_deref(), Some("ragon-csrf.abc"));
        assert_eq!(offered_csrf_protocol(&axum::http::HeaderMap::new()), None);
    }

    /// Finding 1 of the #402 review: ownership is read back from disk after a restart.
    #[test]
    fn ownership_survives_a_restart_and_another_account_still_gets_nothing() {
        let dir = scratch("restart");
        let file = dir.join(OWNERS_FILE);
        let first = PublicRelay::durable(&file);
        assert!(first.claim("t1", "Account-A") && first.claim("t2", "account-b"));
        assert!(!first.claim("t1", "account-b"), "a thread keeps its first owner");
        drop(first);
        let second = PublicRelay::durable(&file);
        assert!(!second.is_sealed());
        assert!(second.owns("t1", "account-a") && second.owns("t2", "account-b"));
        assert!(!second.owns("t1", "account-b") && !second.owns("t2", "account-a"));
        assert!(!second.claim("t1", "account-b"), "a restart does not hand a thread over");
        let mut answer = json!({ "result": { "data": [{ "id": "t1" }, { "id": "t2" }] } });
        filter_list(&second, "account-a", &mut answer);
        assert_eq!(answer["result"]["data"], json!([{ "id": "t1" }]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_claim_is_on_disk_before_the_caller_is_told_and_a_failed_write_owns_nothing() {
        let dir = scratch("write");
        let relay = PublicRelay::durable(&dir.join(OWNERS_FILE));
        assert!(relay.claim("t1", "account-a"));
        let text = std::fs::read_to_string(dir.join(OWNERS_FILE)).unwrap();
        assert!(text.contains("\"t1\"") && text.contains("account-a"), "{text}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.join(OWNERS_FILE)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // A file that cannot be written (here: a folder in its place): the claim fails, nothing is owned.
        let blocked = dir.join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        let stuck = PublicRelay { file: Some(blocked), ..PublicRelay::default() };
        assert!(!stuck.claim("t9", "account-a"));
        assert!(!stuck.owns("t9", "account-a"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_that_cannot_be_trusted_seals_the_relay_and_refuses_every_claim() {
        let dir = scratch("sealed");
        // Too large.
        let big = dir.join("big");
        std::fs::write(&big, vec![b'x'; (OWNERS_FILE_MAX + 1) as usize]).unwrap();
        let relay = PublicRelay::durable(&big);
        assert!(relay.is_sealed() && !relay.claim("t1", "account-a") && !relay.has_room());
        // A folder in its place.
        assert!(PublicRelay::durable(&dir).is_sealed());
        // A link in its place is never followed.
        #[cfg(unix)]
        {
            let target = dir.join("target");
            std::fs::write(&target, "{\"thread\":\"t1\",\"account\":\"account-a\"}\n").unwrap();
            let link = dir.join("link");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            let relay = PublicRelay::durable(&link);
            assert!(relay.is_sealed() && !relay.owns("t1", "account-a") && !relay.claim("t2", "account-a"));
            assert_eq!(std::fs::read_to_string(&target).unwrap().lines().count(), 1, "nothing was appended through the link");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_damaged_line_leaves_only_its_own_thread_unowned_and_the_first_claim_wins() {
        let dir = scratch("damaged");
        let file = dir.join(OWNERS_FILE);
        std::fs::write(
            &file,
            "{\"thread\":\"t1\",\"account\":\"account-a\"}\nnot json\n{\"thread\":\"t1\",\"account\":\"account-b\"}\n{\"thread\":\"t2\",\"acc",
        )
        .unwrap();
        let relay = PublicRelay::durable(&file);
        assert!(relay.owns("t1", "account-a") && !relay.owns("t1", "account-b"));
        assert!(!relay.owns("t2", "account-a"), "a torn last line owns nothing");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_name_too_long_or_empty_is_never_claimed() {
        let relay = PublicRelay::default();
        assert!(!relay.claim("", "account-a") && !relay.claim("t", "") && !relay.claim(&"t".repeat(NAME_MAX + 1), "account-a"));
    }

    /// Finding 3 of the #402 review: a count outlives the tab and is given back once, by an
    /// authoritative signal.
    #[test]
    fn a_running_turn_is_counted_once_per_thread_and_given_back_once() {
        let relay = PublicRelay::default();
        relay.claim("t1", "account-a");
        let counting = Arc::new(Counting::default());
        let caps: Arc<dyn Caps> = counting.clone();
        assert_eq!(relay.turn_begin("t1", "account-a", &caps), Ok(true));
        assert_eq!(relay.turn_begin("t1", "account-a", &caps), Ok(false), "a second start on a running thread adds nothing");
        assert_eq!(counting.started.load(Ordering::SeqCst), 1);
        assert!(relay.turn_begin("t1", "account-b", &caps).is_err(), "another account's thread is not counted for it");
        assert!(!relay.turn_end("t1", "account-b"), "another account cannot end it");
        assert!(relay.turn_end("t1", "account-a"));
        assert!(!relay.turn_end("t1", "account-a"), "two tabs seeing the same completion give back one");
        assert_eq!(counting.ended.load(Ordering::SeqCst), 1);
        // The cap holds: two running, the third is refused.
        assert_eq!(relay.turn_begin("a", "account-a", &caps), Ok(true));
        assert_eq!(relay.turn_begin("b", "account-a", &caps), Ok(true));
        assert!(relay.turn_begin("c", "account-a", &caps).is_err());
    }

    #[test]
    fn a_turn_list_answer_is_the_authority_for_a_stale_or_lost_count() {
        let relay = PublicRelay::default();
        relay.claim("t1", "account-a");
        let counting = Arc::new(Counting::default());
        let caps: Arc<dyn Caps> = counting.clone();
        let list = |status: &str| json!({ "id": 1, "result": { "data": [{ "id": "u1", "status": status }] } });
        relay.turn_begin("t1", "account-a", &caps).unwrap();
        // Still running: the count stays. An error, a missing list and a missing status change nothing.
        relay.reconcile("t1", "account-a", &caps, &list("inProgress"));
        relay.reconcile("t1", "account-a", &caps, &json!({ "id": 1, "error": { "message": "x" } }));
        relay.reconcile("t1", "account-a", &caps, &json!({ "id": 1, "result": {} }));
        relay.reconcile("t1", "account-a", &caps, &json!({ "id": 1, "result": { "data": [{ "id": "u1" }] } }));
        assert!(relay.turn_counted("t1", "account-a"));
        // Another account's answer for the thread cannot end it.
        relay.reconcile("t1", "account-b", &caps, &list("completed"));
        assert!(relay.turn_counted("t1", "account-a"));
        // Completed (or no turn at all): given back, once.
        relay.reconcile("t1", "account-a", &caps, &list("completed"));
        relay.reconcile("t1", "account-a", &caps, &list("completed"));
        assert!(!relay.turn_counted("t1", "account-a"));
        assert_eq!(counting.ended.load(Ordering::SeqCst), 1);
        // A node that restarted lost its counts: a running turn is counted again.
        relay.reconcile("t1", "account-a", &caps, &list("inProgress"));
        assert!(relay.turn_counted("t1", "account-a"));
        relay.reconcile("t1", "account-a", &caps, &json!({ "id": 1, "result": { "data": [] } }));
        assert!(!relay.turn_counted("t1", "account-a"));
        assert_eq!((counting.started.load(Ordering::SeqCst), counting.ended.load(Ordering::SeqCst)), (2, 2));
    }

    #[test]
    fn an_adopted_turn_over_the_cap_is_tracked_but_never_gives_back_a_count_it_did_not_take() {
        let relay = PublicRelay::default();
        for t in ["a", "b", "c"] {
            relay.claim(t, "account-a");
        }
        let counting = Arc::new(Counting::default());
        let caps: Arc<dyn Caps> = counting.clone();
        relay.turn_begin("a", "account-a", &caps).unwrap();
        relay.turn_begin("b", "account-a", &caps).unwrap();
        relay.reconcile("c", "account-a", &caps, &json!({ "result": { "data": [{ "status": "inProgress" }] } }));
        assert!(relay.turn_counted("c", "account-a"));
        assert!(relay.turn_end("c", "account-a"));
        assert_eq!(counting.ended.load(Ordering::SeqCst), 0, "nothing was taken for c, so nothing is given back");
    }

    /// Finding 7 of the #402 review.
    #[test]
    fn every_shape_that_names_a_thread_is_found() {
        let names = |v: Value| event_threads(&v).map(|ids| ids.into_iter().map(str::to_string).collect::<Vec<_>>());
        assert_eq!(names(json!({ "method": "turn/started", "params": { "threadId": "t1" } })), Some(vec!["t1".to_string()]));
        assert_eq!(names(json!({ "method": "thread/started", "params": { "thread": { "id": "t2", "cwd": "/x" } } })), Some(vec!["t2".to_string()]));
        assert_eq!(names(json!({ "method": "x", "params": { "conversationId": "t3" } })), Some(vec!["t3".to_string()]));
        let mut both = names(json!({ "method": "x", "params": { "turn": { "threadId": "t4" }, "items": [{ "thread_id": "t5" }] } })).unwrap();
        both.sort();
        assert_eq!(both, vec!["t4".to_string(), "t5".to_string()]);
        assert_eq!(names(json!({ "method": "account/updated" })), Some(vec![]));
        assert_eq!(names(json!({ "method": "account/updated", "params": { "plan": "x" } })), Some(vec![]));
        // A name that is not text, or a thread object with no id, cannot be judged.
        assert_eq!(names(json!({ "method": "x", "params": { "threadId": 7 } })), None);
        assert_eq!(names(json!({ "method": "x", "params": { "thread": { "cwd": "/x" } } })), None);
        assert_eq!(names(json!({ "method": "x", "params": { "a": { "b": { "threadId": null } } } })), None);
    }
}
