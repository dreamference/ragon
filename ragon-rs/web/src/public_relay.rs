//! The public listener's relay binding (PW-60, PW10 review fix): a `/ws` tab opened on the public
//! name is bound to the verified account that signed in, not to the node's shared internal
//! session. The account owns the threads its tabs start; it may attach to, steer, interrupt or
//! answer approvals of only those; its thread lists show only those; and its open sockets and
//! running turns count against the per-account caps of the limiter (PUBLIC_WEB §8). Every
//! refusal here is fail closed: an unknown thread, a full table and a missing account all refuse.
//!
//! Ownership is durable: each claim is appended to a file in the node's private state folder
//! before the page learns the thread's id, and the file is read again at start, so a restart
//! loses no account's list. The LAN relay records new sessions under the verified home account
//! in the same store. Sessions without positive ownership evidence stay private to the LAN.
//!
//! Running turns are counted per account and thread here, not per tab: a closed tab does not end
//! the node's turn, so the count is given back only when the node says the turns are over. Each
//! release is bound to what it describes: a start waits for its answer (the answer names the
//! turn), a `turn/completed` ends the turn it names, and the count goes only when no start is
//! waiting and no named turn is left, so the end of an older turn never releases a newer one. A
//! `thread/turns/list` answer is stamped with the moment it was asked and changes nothing the
//! relay has touched since.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::sync::Notify;

/// The per-account caps the relay counts against (the sign-in service's limiter).
pub trait Caps: Send + Sync {
    fn frame_limit(&self) -> usize {
        crate::public_limits::Config::default().ws_frame_max as usize
    }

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

/// The turns of one thread counted against an account; `counted` is false for one adopted while
/// the account was already at its cap (it was never counted, so its end gives nothing back).
struct Running {
    account: String,
    caps: Arc<dyn Caps>,
    counted: bool,
    /// The ids of the turns the node has named and not yet completed.
    turns: std::collections::HashSet<String>,
    /// Starts sent and not yet answered.
    unanswered: u32,
    uncertain: bool,
    /// Completions observed before the corresponding start reply on another connection.
    early_ends: std::collections::HashSet<String>,
}

/// The running turns, and when each thread's count was last touched (a counter, not a clock).
#[derive(Default)]
struct Turns {
    running: HashMap<String, Running>,
    touched: HashMap<String, u64>,
    seq: u64,
}

impl Turns {
    fn touch(&mut self, thread: &str) {
        self.seq += 1;
        self.touched.insert(thread.to_string(), self.seq);
    }

    /// Gives the thread's count back (once) when nothing is left to wait for.
    fn release_if_idle(&mut self, thread: &str, account: &str) -> bool {
        let idle = self.running.get(thread).is_some_and(|r| r.account == account && r.turns.is_empty() && r.unanswered == 0 && !r.uncertain);
        if !idle {
            return false;
        }
        if let Some(r) = self.running.remove(thread)
            && r.counted
        {
            r.caps.turn_end(&r.account);
        }
        self.touch(thread);
        true
    }
}

/// Which account owns which thread, the running turns each account is counted for, and the close
/// signal of each public socket.
#[derive(Default)]
pub struct PublicRelay {
    owners: Mutex<HashMap<String, String>>,
    stops: Mutex<HashMap<u64, Arc<Notify>>>,
    turns: Mutex<Turns>,
    /// Where claims are kept; None keeps them in memory only (tests).
    file: Option<PathBuf>,
    // A changed file is re-read under its writer lock before another owner is assigned.
    file_stamp: Mutex<Option<FileStamp>>,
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

    /// One ownership snapshot for a whole list or event, including claims written by a
    /// different relay since startup. On contention or a damaged store the caller gets none.
    fn snapshot(&self, for_claim: bool) -> Option<std::sync::MutexGuard<'_, HashMap<String, String>>> {
        if self.sealed {
            return None;
        }
        let mut owners = lock(&self.owners);
        if let Some(path) = &self.file {
            let input = match open_plain(std::fs::OpenOptions::new().read(true), path) {
                Ok(input) => input,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && owners.is_empty() => return Some(owners),
                Err(_) => return None,
            };
            input.try_lock_shared().ok()?;
            let result = refresh_claims(&input, &mut owners, &mut lock(&self.file_stamp));
            input.unlock().ok()?;
            let complete = result.ok()?;
            if for_claim && (!complete || input.metadata().ok()?.len() >= OWNERS_FILE_MAX) {
                return None;
            }
        }
        Some(owners)
    }

    pub fn owns(&self, thread: &str, account: &str) -> bool {
        self.owns_all(&[thread], account)
    }

    pub(crate) fn owns_all(&self, threads: &[&str], account: &str) -> bool {
        if threads.is_empty() {
            return true;
        }
        let who = key(account);
        account.trim().to_lowercase() == who && self.snapshot(false).is_some_and(|owners| threads.iter().all(|id| owners.get(*id) == Some(&who)))
    }

    pub fn has_room(&self) -> bool {
        self.snapshot(true).is_some_and(|owners| owners.len() < MAX_OWNED)
    }

    /// Records `account` as the owner of a thread it just opened, durably; false when another
    /// account has it, when the table is full or sealed, or when the record could not be written
    /// (then nothing is owned).
    pub fn claim(&self, thread: &str, account: &str) -> bool {
        let who = key(account);
        if self.sealed || thread.is_empty() || thread.len() > NAME_MAX || who.is_empty() || who.len() > NAME_MAX || account.trim().to_lowercase() != who {
            return false;
        }
        let mut owners = lock(&self.owners);
        if let Some(file) = &self.file {
            return record_claim(file, &mut owners, &mut lock(&self.file_stamp), thread, &who).unwrap_or(false);
        }
        if let Some(owner) = owners.get(thread) {
            return *owner == who;
        }
        if owners.len() >= MAX_OWNED {
            return false;
        }
        owners.insert(thread.to_string(), who);
        true
    }

    /// A turn start for `thread` is about to be sent for `account`: counts the account for it
    /// when the thread has no count yet. Err: the account is at its cap, or the thread's turn is
    /// counted for another account. Every Ok is matched by one `start_answered` or `start_failed`.
    pub fn turn_begin(&self, thread: &str, account: &str, caps: &Arc<dyn Caps>) -> Result<(), String> {
        let who = key(account);
        let mut t = lock(&self.turns);
        match t.running.get_mut(thread) {
            Some(r) if r.account == who => {
                if !r.counted {
                    return Err("The account is at its running turn limit.".into());
                }
                if r.unanswered as usize + r.turns.len() >= 4096 {
                    return Err("Too many unresolved turns.".into());
                }
                r.unanswered += 1;
            }
            Some(_) => return Err("That session is not yours.".to_string()),
            None => {
                if !caps.turn_start(&who) {
                    return Err("This account is at its running turns.".to_string());
                }
                t.running.insert(thread.to_string(), Running { account: who, caps: caps.clone(), counted: true, turns: Default::default(), unanswered: 1, uncertain: false, early_ends: Default::default() });
            }
        }
        t.touch(thread);
        Ok(())
    }

    /// The node answered a start: `turn` is the id it named. The turn is now known by name.
    pub fn start_answered(&self, thread: &str, account: &str, turn: Option<&str>) {
        let who = key(account);
        let mut t = lock(&self.turns);
        if let Some(r) = t.running.get_mut(thread)
            && r.account == who
        {
            r.unanswered = r.unanswered.saturating_sub(1);
            if let Some(id) = turn.filter(|id| !id.is_empty() && id.len() <= NAME_MAX) {
                if !r.early_ends.remove(id) { r.turns.insert(id.to_string()); }
            } else {
                r.uncertain = true;
            }
            if r.unanswered == 0 { r.early_ends.clear(); }
        }
        t.release_if_idle(thread, &who);
        t.touch(thread);
    }

    /// A start was refused, answered with an error or never sent: the count goes when nothing else
    /// still runs or waits on the thread.
    pub fn start_failed(&self, thread: &str, account: &str) {
        let who = key(account);
        let mut t = lock(&self.turns);
        if let Some(r) = t.running.get_mut(thread)
            && r.account == who
        {
            r.unanswered = r.unanswered.saturating_sub(1);
        }
        t.release_if_idle(thread, &who);
        t.touch(thread);
    }

    /// The node reported a turn of `thread` completed (`turn` its id, when it names one). Only the
    /// turn it names ends; the count goes when no turn and no start is left. False when the
    /// account has no count for the thread.
    pub fn turn_completed(&self, thread: &str, account: &str, turn: Option<&str>) -> bool {
        let who = key(account);
        let mut t = lock(&self.turns);
        match t.running.get_mut(thread) {
            Some(r) if r.account == who => {
                match turn {
                    Some(id) => {
                        if !r.turns.remove(id) && r.unanswered > 0 && id.len() <= NAME_MAX && r.early_ends.len() < 4096 {
                            r.early_ends.insert(id.to_owned());
                        }
                    }
                    None => {}
                }
            }
            _ => return false,
        }
        t.release_if_idle(thread, &who);
        t.touch(thread);
        true
    }

    /// Whether a turn of `thread` is counted for `account` (tests).
    pub fn turn_counted(&self, thread: &str, account: &str) -> bool {
        lock(&self.turns).running.get(thread).is_some_and(|r| r.account == key(account))
    }

    /// The moment to stamp a `thread/turns/list` request with, taken when it is sent.
    pub fn stamp(&self) -> u64 {
        lock(&self.turns).seq
    }

    /// The answer to a `thread/turns/list` (newest turn first) a tab asked for `thread` at `stamp`.
    /// An answer older than the last change of the thread's count (a start, an answer, a
    /// completion happened since it was asked) says nothing about now and is dropped. Otherwise,
    /// when the newest turn runs the account is counted for it (a node that restarted lost its
    /// counts), and when none runs a count it still holds is given back. An answer that says
    /// neither (an error, no list, no status) changes nothing: a count is never dropped on a guess.
    pub fn reconcile(&self, thread: &str, stamp: u64, account: &str, caps: &Arc<dyn Caps>, answer: &Value) {
        if answer.get("error").is_some() || !self.owns(thread, account) {
            return;
        }
        let who = key(account);
        let Some(data) = answer.pointer("/result/data").and_then(Value::as_array) else { return };
        if data.len() > 1 || (data.is_empty() && !answer["result"]["nextCursor"].is_null()) { return }
        let mut t = lock(&self.turns);
        if t.touched.get(thread).is_some_and(|at| *at > stamp) {
            return;
        }
        match data.first().map(|turn| (turn.get("status").and_then(Value::as_str), turn.get("id").and_then(Value::as_str))) {
            Some((Some("inProgress"), Some(id))) if !id.is_empty() && id.len() <= NAME_MAX => {
                if !t.running.contains_key(thread) {
                    let counted = caps.turn_start(&who);
                    let turns = [id.to_string()].into_iter().collect();
                    t.running.insert(thread.to_string(), Running { account: who, caps: caps.clone(), counted, turns, unanswered: 0, uncertain: false, early_ends: Default::default() });
                    t.touch(thread);
                } else if let Some(r) = t.running.get_mut(thread) && r.uncertain && r.unanswered == 0 {
                    r.turns.clear();
                    r.turns.insert(id.into());
                    r.uncertain = false;
                    t.touch(thread);
                }
            }
            None | Some((Some("completed" | "interrupted" | "failed"), Some(_))) => {
                if let Some(r) = t.running.get_mut(thread)
                    && r.account == who
                {
                    r.turns.clear();
                    // A terminal snapshot cannot identify a start whose reply was lost.
                    // Keep its reservation until we can associate it with a named turn.
                }
                t.release_if_idle(thread, &who);
            }
            _ => {}
        }
    }
}

/// Every claim of `file`, or Err when the file cannot be trusted.
/// Only an unfiltered first page sorted newest first can speak for the current turn.
pub(crate) fn latest_page(message: &Value) -> bool {
    message["params"].as_object().is_some_and(|p| {
        p.get("sortDirection").and_then(Value::as_str) == Some("desc")
            && p.get("limit").and_then(Value::as_u64) == Some(1)
            && p.keys().all(|k| matches!(k.as_str(), "threadId" | "sortDirection" | "limit"))
    })
}

/// The LAN owner comes from this home's provisioned account record, or from the primary's
/// verification of its active credential. A damaged provisioned record cannot select a fallback.
pub(crate) async fn lan_account(server: &crate::server::Server) -> Option<String> {
    let config = &server.config;
    let record = config.state_dir.join(crate::server::SERVED_ACCOUNT);
    let name = match read_plain(&record, 8192) {
        Ok(bytes) => {
            let doc: Value = serde_json::from_slice(&bytes).ok()?;
            if !doc["user_id"].as_str().is_some_and(|id| !id.is_empty()) && !doc["user_id"].is_u64() {
                return None;
            }
            doc["username"].as_str()?.to_owned()
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let bytes = read_plain(&config.codex_home.join("auth.json"), 1 << 20).ok()?;
            let doc: Value = serde_json::from_slice(&bytes).ok()?;
            let entry = if doc.get("entries").is_some() || doc.get("active").is_some() || doc["version"] == 2 {
                doc["entries"].get(doc["active"].as_str()?)?
            } else {
                &doc
            };
            let tokens = &entry["tokens"];
            let token = tokens["access_token"].as_str()?;
            if token.len() > 16384 || token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
                return None;
            }
            let identity = server.login.verify(token).await?;
            if tokens["account_id"].as_str()? != identity.user_id {
                return None;
            }
            identity.username
        }
        Err(_) => return None,
    };
    let name = name.trim().to_lowercase();
    crate::public_limits::name_is_canonical(&name).then_some(name)
}

pub(crate) fn read_plain(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    let file = open_plain(std::fs::OpenOptions::new().read(true), path)?;
    read_bounded(&file, max)
}

fn read_bounded(file: &std::fs::File, max: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > max {
        return Err(std::io::Error::other("invalid account state file"));
    }
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(std::io::Error::other("account state too large"));
    }
    Ok(bytes)
}

fn read_claims(file: &Path) -> Result<HashMap<String, String>, ()> {
    let input = match open_plain(std::fs::OpenOptions::new().read(true), file) {
        Ok(input) => input,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(_) => return Err(()),
    };
    input.try_lock_shared().map_err(|_| ())?;
    let bytes = read_bounded(&input, OWNERS_FILE_MAX);
    input.unlock().map_err(|_| ())?;
    parse_claims(&bytes.map_err(|_| ())?)
}

fn parse_claims(bytes: &[u8]) -> Result<HashMap<String, String>, ()> {
    let mut owners = HashMap::new();
    for line in bytes.split(|&byte| byte == b'\n') {
        if let Ok(claim) = serde_json::from_slice::<Claim>(line)
            && !claim.thread.is_empty()
            && claim.thread.len() <= NAME_MAX
            && crate::public_limits::name_is_canonical(&claim.account)
        {
            if owners.len() == MAX_OWNED && !owners.contains_key(&claim.thread) {
                return Err(());
            }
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
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let opened = options.open(file)?;
    let meta = opened.metadata()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(std::io::Error::other("linked account state file"));
        }
    }
    if !meta.is_file() {
        return Err(std::io::Error::other("expected a plain file"));
    }
    Ok(opened)
}

#[derive(PartialEq)]
struct FileStamp {
    size: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    inode: (u64, u64),
}

impl FileStamp {
    fn read(file: &std::fs::File) -> std::io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        Ok(Self {
            size: meta.len(), modified: meta.modified()?,
            #[cfg(unix)]
            inode: (meta.dev(), meta.ino()),
        })
    }
}

/// Compare, append and sync on the same plain-file handle; two relays sharing a home
/// cannot both assign a previously unseen thread. A busy writer refuses this claim.
fn record_claim(
    file: &Path,
    owners: &mut HashMap<String, String>,
    cached: &mut Option<FileStamp>,
    thread: &str,
    account: &str,
) -> std::io::Result<bool> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut out = open_plain(&options, file)?;
    out.try_lock()?;
    let result = append_locked(&mut out, owners, cached, thread, account);
    // An app-server child can briefly inherit the open descriptor between fork and exec.
    // Release explicitly so the next claim never waits for a child's copy to close.
    out.unlock()?;
    result
}

fn append_locked(
    out: &mut std::fs::File,
    owners: &mut HashMap<String, String>,
    cached: &mut Option<FileStamp>,
    thread: &str,
    account: &str,
) -> std::io::Result<bool> {
    use std::io::Write;
    if !refresh_claims(out, owners, cached)? {
        return Ok(false);
    }
    if let Some(existing) = owners.get(thread) {
        return Ok(existing == account);
    }
    if owners.len() >= MAX_OWNED {
        return Ok(false);
    }
    let mut line =
        serde_json::to_string(&Claim { thread: thread.to_string(), account: account.to_string() }).map_err(std::io::Error::other)?;
    line.push('\n');
    if out.metadata()?.len().saturating_add(line.len() as u64) > OWNERS_FILE_MAX {
        return Err(std::io::Error::other("owners file is full"));
    }
    out.write_all(line.as_bytes())?;
    out.sync_data()?;
    *cached = Some(FileStamp::read(out)?);
    owners.insert(thread.into(), account.into());
    Ok(true)
}

/// Reads a changed file while the caller holds its lock. An incomplete final line can be
/// ignored when listing existing owners, but the next writer must never append to that line.
fn refresh_claims(file: &std::fs::File, owners: &mut HashMap<String, String>, cached: &mut Option<FileStamp>) -> std::io::Result<bool> {
    let stamp = FileStamp::read(file)?;
    if cached.as_ref() == Some(&stamp) {
        return Ok(true);
    }
    use std::io::Seek;
    let mut reader = file;
    reader.rewind()?;
    let bytes = read_bounded(reader, OWNERS_FILE_MAX)?;
    let disk = parse_claims(&bytes).map_err(|_| std::io::Error::other("invalid ownership record"))?;
    if owners.iter().any(|(id, name)| disk.get(id) != Some(name)) {
        return Err(std::io::Error::other("ownership record changed"));
    }
    *owners = disk;
    let complete = bytes.is_empty() || bytes.ends_with(b"\n");
    *cached = complete.then_some(stamp);
    Ok(complete)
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
    let params = &message["params"];
    if matches!(method, "thread/resume" | "thread/fork") && (params.get("path").is_some() || params.get("history").is_some()) {
        return Some("A session is attached by its id on this page.");
    }
    if matches!(method, "thread/resume" | "thread/fork" | "turn/start" | "turn/interrupt") && thread_of(message).is_none() {
        return Some("A session is named by its id on this page.");
    }
    for field in ["threadId", "conversationId"] {
        if let Some(value) = params.get(field)
            && !value.as_str().is_some_and(|id| relay.owns(id, account))
        {
            return Some("That session is not yours.");
        }
    }
    None
}

/// Keeps only the threads `account` owns in a `thread/list` style answer's `data`.
pub fn filter_list(relay: &PublicRelay, account: &str, value: &mut Value) {
    if value.get("error").is_some() { return }
    let Some(data) = value.pointer_mut("/result/data").and_then(Value::as_array_mut) else {
        *value = serde_json::json!({ "id": value["id"], "error": { "code": -32000, "message": "Invalid session list." } });
        return;
    };
    let who = key(account);
    let Some(owners) = relay.snapshot(false).filter(|_| account.trim().to_lowercase() == who) else {
        *value = serde_json::json!({ "id": value["id"], "error": { "code": -32000, "message": "Session ownership is unavailable." } });
        return;
    };
    data.retain(|item| {
        let id = item.as_str().or_else(|| item.get("id").and_then(Value::as_str));
        id.is_some_and(|id| owners.get(id) == Some(&who))
    });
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
        let dir = std::env::temp_dir().join(format!("pr-owners-{tag}-{}", crate::auth::random_hex(8)));
        std::fs::create_dir(&dir).unwrap();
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

    fn counting() -> (Arc<Counting>, Arc<dyn Caps>) {
        let counting = Arc::new(Counting::default());
        let caps: Arc<dyn Caps> = counting.clone();
        (counting, caps)
    }

    fn list(status: &str) -> Value {
        json!({ "id": 1, "result": { "data": [{ "id": "u1", "status": status }] } })
    }

    /// Finding 3 of the #402 review: a count outlives the tab and is given back once, by the
    /// node's own word about the turn it describes.
    #[test]
    fn concurrent_relays_keep_the_first_owner_and_never_grow_an_oversized_file() {
        let dir = scratch("writers");
        let file = dir.join(OWNERS_FILE);
        let first = PublicRelay::durable(&file);
        let second = PublicRelay::durable(&file);
        assert!(first.claim("one", "account-a"));
        assert!(second.owns("one", "account-a"), "a live relay reads another listener’s new claim");
        let size = std::fs::metadata(&file).unwrap().len();
        assert!(!second.claim("one", "account-b"));
        assert!(!second.owns("one", "account-b"));
        assert_eq!(std::fs::metadata(&file).unwrap().len(), size);
        let handle = std::fs::OpenOptions::new().append(true).open(&file).unwrap();
        handle.set_len(OWNERS_FILE_MAX).unwrap();
        assert!(!first.claim("two", "account-a"));
        assert!(!first.owns("two", "account-a"));
        assert_eq!(handle.metadata().unwrap().len(), OWNERS_FILE_MAX);
        handle.set_len(OWNERS_FILE_MAX + 1).unwrap();
        assert!(!first.owns("one", "account-a"), "oversized state must invalidate a cached grant");
        assert!(!first.has_room());
        let mut reply = json!({"id":8,"result":{"data":[{"id":"one"}]}});
        filter_list(&first, "account-a", &mut reply);
        assert!(reply.get("result").is_none() && reply.get("error").is_some());
        drop(handle);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_hard_link_cannot_supply_or_receive_an_owner_claim() {
        let dir = scratch("link");
        let target = dir.join("other");
        let file = dir.join(OWNERS_FILE);
        let original = br#"{"thread":"one","account":"account-a"}"#;
        std::fs::write(&target, original).unwrap();
        std::fs::hard_link(&target, &file).unwrap();
        let relay = PublicRelay::durable(&file);
        assert!(relay.is_sealed());
        assert!(!relay.owns("one", "account-a") && !relay.claim("two", "account-b"));
        assert_eq!(std::fs::read(&target).unwrap(), original);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn malformed_thread_references_and_list_results_are_refused() {
        let relay = PublicRelay::default();
        relay.claim("one", "account-a");
        let params = json!({"threadId":"one","conversationId":"other"});
        assert!(refuse(&relay, "account-a", &json!({"method":"thread/resume","params":params})).is_some());
        assert!(refuse(&relay, "account-a", &json!({"method":"thread/fork","params":{"threadId":"one","path":"other"}})).is_some());
        let mut bad = json!({"id":1,"result":{"data":{"id":"other"}}});
        filter_list(&relay, "account-a", &mut bad);
        assert!(bad.get("result").is_none() && bad.get("error").is_some());
    }

    #[test]
    fn only_the_matching_early_completion_settles_a_pending_start() {
        let relay = PublicRelay::default();
        let (_, caps) = counting();
        for (thread, completion, expected) in [("one", "old", true), ("two", "new", false)] {
            relay.claim(thread, "account-a");
            relay.turn_begin(thread, "account-a", &caps).unwrap();
            relay.turn_completed(thread, "account-a", Some(completion));
            assert!(relay.turn_counted(thread, "account-a"));
            relay.start_answered(thread, "account-a", Some("new"));
            assert_eq!(relay.turn_counted(thread, "account-a"), expected);
        }
    }

    #[test]
    fn only_a_current_known_turn_state_settles_an_uncertain_start() {
        let relay = PublicRelay::default();
        relay.claim("one", "account-a");
        let (_, caps) = counting();
        relay.turn_begin("one", "account-a", &caps).unwrap();
        relay.start_answered("one", "account-a", None);
        let stamp = relay.stamp();
        relay.reconcile("one", stamp, "account-a", &caps, &list("unknown"));
        relay.reconcile("one", stamp, "account-a", &caps, &list("completed"));
        relay.reconcile("one", stamp, "account-a", &caps, &json!({"result":{"data":[]}}));
        relay.turn_completed("one", "account-a", None);
        assert!(relay.turn_counted("one", "account-a"));
        for params in [
            json!({"threadId":"one","limit":1,"sortDirection":"asc"}),
            json!({"threadId":"one","limit":1,"sortDirection":"desc","cursor":"older"}),
            json!({"threadId":"one","limit":0,"sortDirection":"desc"}),
        ] {
            assert!(!latest_page(&json!({"params":params})));
        }
        relay.reconcile("one", relay.stamp(), "account-a", &caps, &list("inProgress"));
        relay.turn_completed("one", "account-a", None);
        assert!(relay.turn_counted("one", "account-a"));
        relay.turn_completed("one", "account-a", Some("u1"));
        assert!(!relay.turn_counted("one", "account-a"));
    }

    #[test]
    fn a_running_turn_is_counted_once_per_thread_and_given_back_once() {
        let relay = PublicRelay::default();
        relay.claim("t1", "account-a");
        let (counting, caps) = counting();
        assert!(relay.turn_begin("t1", "account-a", &caps).is_ok());
        assert!(relay.turn_begin("t1", "account-a", &caps).is_ok(), "a second start on a running thread is allowed");
        assert_eq!(counting.started.load(Ordering::SeqCst), 1, "but adds no count");
        assert!(relay.turn_begin("t1", "account-b", &caps).is_err(), "another account's thread is not counted for it");
        relay.start_answered("t1", "account-a", Some("u1"));
        relay.start_answered("t1", "account-a", Some("u2"));
        assert!(!relay.turn_completed("t1", "account-b", Some("u1")), "another account cannot end it");
        assert!(relay.turn_completed("t1", "account-a", Some("u1")));
        assert!(relay.turn_counted("t1", "account-a"), "u2 still runs");
        assert!(relay.turn_completed("t1", "account-a", Some("u2")));
        assert!(!relay.turn_counted("t1", "account-a"));
        assert!(!relay.turn_completed("t1", "account-a", Some("u2")), "two tabs seeing the same completion give back one");
        assert_eq!(counting.ended.load(Ordering::SeqCst), 1);
        // The cap holds: two running, the third is refused.
        assert!(relay.turn_begin("a", "account-a", &caps).is_ok());
        assert!(relay.turn_begin("b", "account-a", &caps).is_ok());
        assert!(relay.turn_begin("c", "account-a", &caps).is_err());
    }

    /// The advisor's first case: a list asked BEFORE a start must not release the start's count.
    #[test]
    fn a_turn_list_asked_before_a_start_cannot_release_it() {
        let relay = PublicRelay::default();
        relay.claim("t1", "account-a");
        let (counting, caps) = counting();
        let stamp = relay.stamp();
        assert!(relay.turn_begin("t1", "account-a", &caps).is_ok());
        relay.start_answered("t1", "account-a", Some("u2"));
        for old in [json!({ "id": 1, "result": { "data": [] } }), list("completed")] {
            relay.reconcile("t1", stamp, "account-a", &caps, &old);
            assert!(relay.turn_counted("t1", "account-a"), "an answer older than the start released its count");
        }
        assert_eq!(counting.ended.load(Ordering::SeqCst), 0);
        // The same answer asked after the start (and settled) is believed.
        relay.turn_completed("t1", "account-a", Some("u2"));
        assert_eq!(counting.ended.load(Ordering::SeqCst), 1);
        // A list asked while a start waits for its answer does not release it either.
        assert!(relay.turn_begin("t1", "account-a", &caps).is_ok());
        let waiting = relay.stamp();
        relay.reconcile("t1", waiting, "account-a", &caps, &json!({ "result": { "data": [] } }));
        assert!(relay.turn_counted("t1", "account-a"), "a start waiting for its answer is still counted");
    }

    /// The advisor's second case: the completion of an older turn, with a new start sent right
    /// after the interrupt, must not release the newer turn.
    #[test]
    fn the_end_of_an_older_turn_never_releases_a_newer_one() {
        let relay = PublicRelay::default();
        relay.claim("t1", "account-a");
        let (counting, caps) = counting();
        relay.turn_begin("t1", "account-a", &caps).unwrap();
        relay.start_answered("t1", "account-a", Some("u1"));
        // The interrupt goes out, and a new start right behind it, before the first completion.
        relay.turn_begin("t1", "account-a", &caps).unwrap();
        relay.turn_completed("t1", "account-a", Some("u1"));
        assert!(relay.turn_counted("t1", "account-a"), "the start still waiting for its answer was released");
        relay.start_answered("t1", "account-a", Some("u2"));
        assert!(relay.turn_counted("t1", "account-a"));
        relay.turn_completed("t1", "account-a", Some("u1"));
        assert!(relay.turn_counted("t1", "account-a"), "a repeated completion of the old turn ended the new one");
        relay.turn_completed("t1", "account-a", Some("u2"));
        assert!(!relay.turn_counted("t1", "account-a"));
        assert_eq!(counting.ended.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_refused_start_gives_back_only_what_nothing_else_holds() {
        let relay = PublicRelay::default();
        relay.claim("t1", "account-a");
        let (counting, caps) = counting();
        relay.turn_begin("t1", "account-a", &caps).unwrap();
        relay.start_failed("t1", "account-a");
        assert!(!relay.turn_counted("t1", "account-a"), "the only start failed");
        assert_eq!(counting.ended.load(Ordering::SeqCst), 1);
        // A second start on a running thread fails: the running turn stays counted.
        relay.turn_begin("t1", "account-a", &caps).unwrap();
        relay.start_answered("t1", "account-a", Some("u1"));
        relay.turn_begin("t1", "account-a", &caps).unwrap();
        relay.start_failed("t1", "account-a");
        assert!(relay.turn_counted("t1", "account-a"));
        assert_eq!(counting.ended.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_turn_list_answer_is_the_authority_for_a_stale_or_lost_count() {
        let relay = PublicRelay::default();
        relay.claim("t1", "account-a");
        let (counting, caps) = counting();
        relay.turn_begin("t1", "account-a", &caps).unwrap();
        relay.start_answered("t1", "account-a", Some("u1"));
        let stamp = relay.stamp();
        // Still running: the count stays. An error, a missing list and a missing status change nothing.
        relay.reconcile("t1", stamp, "account-a", &caps, &list("inProgress"));
        relay.reconcile("t1", stamp, "account-a", &caps, &json!({ "id": 1, "error": { "message": "x" } }));
        relay.reconcile("t1", stamp, "account-a", &caps, &json!({ "id": 1, "result": {} }));
        relay.reconcile("t1", stamp, "account-a", &caps, &json!({ "id": 1, "result": { "data": [{ "id": "u1" }] } }));
        assert!(relay.turn_counted("t1", "account-a"));
        // Another account's answer for the thread cannot end it.
        relay.reconcile("t1", stamp, "account-b", &caps, &list("completed"));
        assert!(relay.turn_counted("t1", "account-a"));
        // Completed (or no turn at all): given back, once.
        relay.reconcile("t1", stamp, "account-a", &caps, &list("completed"));
        relay.reconcile("t1", stamp, "account-a", &caps, &list("completed"));
        assert!(!relay.turn_counted("t1", "account-a"));
        assert_eq!(counting.ended.load(Ordering::SeqCst), 1);
        // A node that restarted lost its counts: a running turn is counted again.
        let stamp = relay.stamp();
        relay.reconcile("t1", stamp, "account-a", &caps, &list("inProgress"));
        assert!(relay.turn_counted("t1", "account-a"));
        let stamp = relay.stamp();
        relay.reconcile("t1", stamp, "account-a", &caps, &json!({ "id": 1, "result": { "data": [] } }));
        assert!(!relay.turn_counted("t1", "account-a"));
        assert_eq!((counting.started.load(Ordering::SeqCst), counting.ended.load(Ordering::SeqCst)), (2, 2));
    }

    #[test]
    fn an_adopted_turn_over_the_cap_is_tracked_but_never_gives_back_a_count_it_did_not_take() {
        let relay = PublicRelay::default();
        for t in ["a", "b", "c"] {
            relay.claim(t, "account-a");
        }
        let (counting, caps) = counting();
        relay.turn_begin("a", "account-a", &caps).unwrap();
        relay.turn_begin("b", "account-a", &caps).unwrap();
        let stamp = relay.stamp();
        relay.reconcile("c", stamp, "account-a", &caps, &json!({ "result": { "data": [{ "id": "u9", "status": "inProgress" }] } }));
        assert!(relay.turn_counted("c", "account-a"));
        assert!(relay.turn_completed("c", "account-a", Some("u9")));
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
