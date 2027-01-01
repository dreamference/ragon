//! What the advisor keeps on the user's machine, and nowhere else: per-session state and log, and
//! the call record (times and outcomes, never content: rulings 47 and 89).
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Session files older than this are removed when the advisor next saves (retention: 30 days; the
/// call record, which holds no content, stays).
pub const RETENTION: Duration = Duration::from_secs(30 * 86_400);
const TRANSCRIPT_LIMIT_MARKER: &str = ".transcript-limit";
const LOCK: &str = ".state.lock";
/// How long a hook waits for its turn to change the session's state. A change takes some milliseconds;
/// a hook that waits longer goes on without saving, because it holds up a tool call.
pub const LOCK_LIMIT: Duration = Duration::from_secs(2);

/// The name a failing command goes by in the saved state: a hash, never the command text, which may
/// carry a secret (AD1 F4). The text is kept in memory only, for the question to the advisor.
pub fn slot(command: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in command.bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
    }
    format!("cmd-{hash:016x}")
}

/// Creates the folder 0700 and makes an existing one 0700 (the advisor's records are the user's own).
pub(crate) fn private_dir(dir: &Path) {
    let _ = fs::create_dir_all(dir);
    set_mode(dir, 0o700);
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
}
#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) {}

/// Opens `path` for writing as a 0600 file, whatever the umask and whatever mode an older file had.
pub(crate) fn private_file(path: &Path, append: bool) -> Option<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.create(true).write(true);
    if append { options.append(true); } else { options.truncate(true); }
    open_private(path, &mut options)
}

fn open_private(path: &Path, options: &mut fs::OpenOptions) -> Option<fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path).ok()?;
    set_mode(path, 0o600);
    Some(file)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CommandState {
    pub rounds: u32,
    /// Item count when the last consult about this command ran.
    pub at: usize,
    /// When that consult was over, in milliseconds since 1970. Only the next consult changes it: a pass
    /// starts the rounds afresh and leaves this as it is (see [`State::answered_ms`]).
    pub at_ms: u64,
    pub advice: String,
    pub told: bool,
}

/// A stuck consult that waits to see whether its command passes: the call that asked, the [`slot`] of the
/// command, and the item count when it asked. The call makes it unlike every other watch of the session.
pub type Watch = (String, String, usize);

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub head: String,
    pub consult_at: usize,
    /// When discovery last returned no usable advisor, in milliseconds since 1970.
    pub discovery_missed_ms: u64,
    pub diff_hash: String,
    pub tree_start: Option<BTreeMap<String, String>>,
    pub tracked_only: bool,
    pub tree_stop: Option<BTreeMap<String, String>>,
    pub tree_turn: Option<String>,
    pub commands: BTreeMap<String, CommandState>,
    /// The turns that were sent back, by Codex's id of the turn.
    pub blocked_ids: Vec<String>,
    /// The same by the index of the turn's newest message: what an earlier build saved, and a stop without an id.
    pub blocked_turns: Vec<usize>,
    /// The last stuck consult, waiting to see whether the command passed afterwards.
    pub pending: Option<Watch>,
    /// Every watch whose pass was recorded; [`State::take`] keeps it.
    pub passed: Vec<Watch>,
    /// An earlier build saved no time of a consult and forgot a command once it had passed. Every consult
    /// it may have left out was over by this moment, in milliseconds since 1970; 0 when there was none.
    pub untimed_until_ms: u64,
}

impl State {
    /// When the last answer about a command was over; 0 without one. A run that was started before this
    /// moment never counts for a later round, whatever happened in between ([`crate::rollout::Rollout::follows`]).
    pub fn answered_ms(&self, slot: &str) -> u64 {
        self.commands.get(slot).map_or(0, |command| command.at_ms).max(self.untimed_until_ms)
    }

    /// Whether the hook that saw the command of `watch` pass is the one that records it. A watch counts
    /// once, also when a newer answer has taken its place meanwhile; that answer's own watch stays.
    pub fn take(&mut self, watch: &Watch) -> bool {
        let marked = self.passed.contains(watch);
        // An earlier build took a watch it had recorded away and left no mark.
        let unmarked = self.pending.is_none() && self.passed.is_empty();
        if !marked {
            self.passed.push(watch.clone());
        }
        if self.pending.as_ref() == Some(watch) {
            self.pending = None;
        }
        !marked && !unmarked
    }

    fn to_json(&self) -> Value {
        let watch = |(call, key, at): &Watch| json!({"call": call, "key": key, "at": at});
        let commands: serde_json::Map<String, Value> = self
            .commands
            .iter()
            .map(|(k, c)| (k.clone(), json!({"rounds": c.rounds, "at": c.at, "at_ms": c.at_ms, "advice": c.advice, "told": c.told})))
            .collect();
        json!({"head": self.head, "consult_at": self.consult_at, "diff_hash": self.diff_hash,
            "discovery_missed_ms": self.discovery_missed_ms,
            "tree_start": self.tree_start, "tracked_only": self.tracked_only, "tree_stop": self.tree_stop, "tree_turn": self.tree_turn, "commands": commands, "blocked_ids": self.blocked_ids, "blocked_turns": self.blocked_turns, "untimed_until_ms": self.untimed_until_ms,
            "pending": self.pending.as_ref().map(watch), "passed": self.passed.iter().map(watch).collect::<Vec<_>>()})
    }

    /// `written_ms` is when the record was last written: no answer it holds can be later.
    fn from_json(value: &Value, written_ms: u64) -> State {
        let mut state = State {
            head: value["head"].as_str().unwrap_or_default().into(),
            tree_start: serde_json::from_value(value["tree_start"].clone()).unwrap_or_default(),
            tracked_only: value["tracked_only"].as_bool().unwrap_or(false),
            tree_stop: serde_json::from_value(value["tree_stop"].clone()).unwrap_or_default(),
            tree_turn: value["tree_turn"].as_str().map(str::to_owned),
            consult_at: value["consult_at"].as_u64().unwrap_or(0) as usize,
            discovery_missed_ms: value["discovery_missed_ms"].as_u64().unwrap_or(0),
            diff_hash: value["diff_hash"].as_str().unwrap_or_default().into(),
            untimed_until_ms: value["untimed_until_ms"].as_u64().unwrap_or(written_ms),
            ..State::default()
        };
        if let Some(map) = value["commands"].as_object() {
            for (key, c) in map {
                state.commands.insert(
                    key.clone(),
                    CommandState {
                        rounds: c["rounds"].as_u64().unwrap_or(0) as u32,
                        at: c["at"].as_u64().unwrap_or(0) as usize,
                        at_ms: c["at_ms"].as_u64().unwrap_or(0),
                        advice: c["advice"].as_str().unwrap_or_default().into(),
                        told: c["told"].as_bool().unwrap_or(false),
                    },
                );
            }
        }
        state.blocked_ids = value["blocked_ids"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
        state.blocked_turns =
            value["blocked_turns"].as_array().map(|a| a.iter().filter_map(|v| v.as_u64().map(|n| n as usize)).collect()).unwrap_or_default();
        let watch = |v: &Value| Some((v["call"].as_str()?.into(), v["key"].as_str()?.into(), v["at"].as_u64().unwrap_or(0) as usize));
        state.pending = watch(&value["pending"]);
        state.passed = value["passed"].as_array().map(|a| a.iter().filter_map(watch).collect()).unwrap_or_default();
        state
    }
}

pub struct Store {
    root: PathBuf,
}

pub(crate) fn safe(session: &str) -> String {
    let cleaned: String = session.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(80).collect();
    if cleaned.is_empty() { "session".into() } else { cleaned }
}

// Every process opens the same registry lock before opening a per-session lease.
// Prune can then retire the lease without a reader or writer holding its old inode.
const PREVIEW_REGISTRY: &str = "preview-registry.lock";

fn open_preview_file(path: &Path, write: bool, create: bool) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true).write(write).create(create);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "expected a regular preview file"));
    }
    Ok(file)
}

fn expired_or_missing(path: &Path, age: Duration) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => meta.modified().ok().and_then(|time| time.elapsed().ok()).is_some_and(|elapsed| elapsed > age),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

impl Store {
    pub fn new(root: &Path) -> Store {
        Store { root: root.to_path_buf() }
    }

    /// Opens the session's preview, or `None` while another process holds one of its locks. It never
    /// waits: a question's skip and time limit do not depend on who reads the previews.
    pub fn preview(&self, session: &str) -> Option<Preview> {
        private_dir(&self.root);
        let path = self.root.join(format!("{}.preview", safe(session)));
        let registry = open_preview_file(&self.root.join(PREVIEW_REGISTRY), true, true).ok()?;
        registry.try_lock().ok()?;
        let lease = open_preview_file(&path.with_extension("preview-lock"), true, true).ok()?;
        lease.try_lock().ok()?;
        let file = open_preview_file(&path, true, true).ok()?;
        // Truncate in place so a Windows reader can keep its existing handle.
        file.set_len(0).ok()?;
        Some(Preview { file, _lease: lease })
    }

    pub fn current_preview(&self, session: &str) -> Option<String> {
        let path = self.root.join(format!("{}.preview", safe(session)));
        let registry = open_preview_file(&self.root.join(PREVIEW_REGISTRY), true, false).ok()?;
        registry.try_lock().ok()?;
        let lease = open_preview_file(&path.with_extension("preview-lock"), true, false).ok()?;
        match lease.try_lock() {
            Ok(()) => {
                // Clear content left by an interrupted hook without deleting an open file.
                if let Ok(file) = open_preview_file(&path, true, false)
                    && file.metadata().is_ok_and(|meta| meta.len() != 0)
                {
                    let _ = file.set_len(0);
                }
                None
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                let mut text = String::new();
                let limit = (crate::schema::MAX_ANSWER_CHARS * 4) as u64;
                open_preview_file(&path, false, false).ok()?.take(limit).read_to_string(&mut text).ok()?;
                (!text.is_empty()).then_some(text)
            }
            Err(_) => None,
        }
    }

    /// The saved state, or why there is none: `NotFound` without a file, `InvalidData` for a file that can be
    /// read and holds no state, and any other error for a file that is there and cannot be read.
    pub fn load(&self, session: &str) -> io::Result<State> {
        let mut file = fs::File::open(self.root.join(format!("{}.state.json", safe(session))))?;
        let written = file.metadata().and_then(|metadata| metadata.modified()).map_or_else(|_| now_ms(), since_1970);
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        let value = serde_json::from_str(&text).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        Ok(State::from_json(&value, written))
    }

    /// Whether nothing usable is saved for the session. A state that cannot be read may hold answers: not new.
    pub(crate) fn is_new(&self, session: &str) -> bool {
        self.load(session).is_err_and(|error| matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::InvalidData))
    }

    /// The saved state, or a new one that starts at `head` when nothing usable is saved. A file that cannot be
    /// read may hold answers, so it stays an error: a new state in its place would ask about them again.
    pub(crate) fn resume(&self, session: &str, head: impl FnOnce() -> String) -> io::Result<State> {
        match self.load(session) {
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::InvalidData) => Ok(State { head: head(), ..State::default() }),
            Err(error) => Err(io::Error::other(format!("the state file cannot be read: {error}"))),
            saved => saved,
        }
    }

    /// [`Store::resume`] for a hook that starts: a new state is saved at once, so the commit the first hook of a
    /// session sees stays its start and later hooks do not ask for one. Of two first hooks both get the state
    /// saved first. One that cannot be saved is still used, and the next hook tries again.
    pub(crate) fn begin(&self, session: &str, head: impl FnOnce() -> String) -> io::Result<State> {
        let mut new = false;
        let state = self.resume(session, || {
            new = true;
            head()
        })?;
        if !new {
            return Ok(state);
        }
        Ok(self.update(session, &state.head, |saved| saved.clone()).unwrap_or(state))
    }

    /// The one way to change a session's state: load, change, save under the session's exclusive lock, so of
    /// two hooks that save at the same moment each keeps what the other one saved. `change` gets the state as
    /// it is now (see [`Store::resume`]) and changes only what its event knows; it must not wait for anything.
    /// `None` when nothing was saved, which the session's log then says with the reason.
    pub fn update<T>(&self, session: &str, head: &str, change: impl FnOnce(&mut State) -> T) -> Option<T> {
        let saved = self.lock(session).and_then(|_held| {
            let mut state = self.resume(session, || head.into())?;
            let result = change(&mut state);
            self.save(session, &state).map(|()| result)
        });
        if let Err(why) = &saved {
            self.log(session, "state", "not-saved", &why.to_string());
        }
        self.prune(RETENTION);
        saved.ok()
    }

    /// The session's lock, held until the file is closed; the system closes it for a hook that is killed. It is
    /// a file of its own, because a save replaces the state file. Taking it renews its age, so [`Store::prune`]
    /// leaves the lock of a session in use alone.
    fn lock(&self, session: &str) -> io::Result<fs::File> {
        private_dir(&self.root);
        // Neither appending (Windows locks no such file) nor cutting it (another hook may hold it).
        let path = self.root.join(format!("{}{LOCK}", safe(session)));
        let file = open_private(&path, fs::OpenOptions::new().create(true).write(true).truncate(false)).ok_or_else(|| io::Error::other("the lock file cannot be opened"))?;
        let started = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::Error(error)) => return Err(error),
                Err(fs::TryLockError::WouldBlock) if started.elapsed() >= LOCK_LIMIT => {
                    return Err(io::Error::other(format!("another hook held the session's state for {} s", LOCK_LIMIT.as_secs())));
                }
                Err(fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        file.set_modified(SystemTime::now())?;
        Ok(file)
    }

    /// Only under the session's lock ([`Store::update`]).
    fn save(&self, session: &str, state: &State) -> io::Result<()> {
        let path = self.root.join(format!("{}.state.json", safe(session)));
        // Written beside it and renamed over it, so a hook that reads at the same moment (the next tool
        // call's) sees the old state or the new one, never a cut-off file that resets the session.
        let staging = path.with_extension(format!("json.{}.tmp", std::process::id()));
        let written = private_file(&staging, false).ok_or_else(|| io::Error::other("the state file cannot be written")).and_then(|mut file| {
            file.write_all(state.to_json().to_string().as_bytes())?;
            file.sync_all()
        });
        written.and_then(|()| fs::rename(&staging, &path)).inspect_err(|_| drop(fs::remove_file(&staging)))
    }

    /// Removes expired session state, logs and inactive previews (never `calls.jsonl`).
    pub fn prune(&self, age: Duration) {
        let Ok(entries) = fs::read_dir(&self.root) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let path = entry.path();
            if name.ends_with(".preview") || name.ends_with(".preview-lock") {
                if expired_or_missing(&path, age) {
                    let _ = self.prune_preview(&path.with_extension("preview"), age);
                }
            } else if (name.ends_with(".state.json") || name.ends_with(LOCK) || name.ends_with(".log") || name.ends_with(TRANSCRIPT_LIMIT_MARKER) || name.starts_with("skip-")) && expired_or_missing(&path, age) {
                let _ = fs::remove_file(path);
            }
        }
    }

    fn prune_preview(&self, path: &Path, age: Duration) -> Option<()> {
        let registry = open_preview_file(&self.root.join(PREVIEW_REGISTRY), true, true).ok()?;
        registry.try_lock().ok()?;
        let lock_path = path.with_extension("preview-lock");
        let lease = match open_preview_file(&lock_path, true, false) {
            Ok(lease) => {
                lease.try_lock().ok()?;
                Some(lease)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(_) => return None,
        };
        if !expired_or_missing(path, age) || !expired_or_missing(&lock_path, age) {
            return None;
        }
        // The registry lock still excludes all openers after the lease handle closes.
        drop(lease);
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
        let _ = fs::remove_file(lock_path);
        Some(())
    }

    /// One write for the whole line with its end: the system appends each write as one piece, so records
    /// that hooks write at the same moment never share a line.
    fn append(&self, name: &str, line: &str) {
        private_dir(&self.root);
        if let Some(mut file) = private_file(&self.root.join(name), true) {
            let _ = file.write_all(format!("{line}\n").as_bytes());
        }
    }

    /// One line in the session's advisor log: every skip and every timeout, with the reason (ADV-T2).
    pub fn log(&self, session: &str, kind: &str, outcome: &str, reason: &str) {
        let reason: String = reason.replace('\n', " ").chars().take(500).collect();
        self.append(&format!("{}.log", safe(session)), &format!("{} {kind} {outcome} {reason}", iso(now())));
    }

    pub(crate) fn log_transcript_limit(&self, session: &str) {
        private_dir(&self.root);
        // Only the hook that creates the marker logs the skip, even if hooks overlap.
        let marker = self.root.join(format!("{}{TRANSCRIPT_LIMIT_MARKER}", safe(session)));
        if fs::File::create_new(&marker).is_ok() {
            set_mode(&marker, 0o600);
            self.log(session, "transcript", "skipped", "advisor transcript exceeds the 16 MiB size limit");
            self.prune(RETENTION);
        }
    }

    /// One line in the local call record: when, how long, what came of it; no content.
    pub fn record_call(&self, session: &str, kind: &str, round: u32, outcome: &str, millis: u128) {
        self.append(
            "calls.jsonl",
            &json!({"ts": iso(now()), "session": safe(session), "kind": kind, "round": round,
                "outcome": outcome, "ms": millis as u64, "retry_passed": null})
            .to_string(),
        );
    }

    /// Whether the retry after a consult passed, appended when it is seen.
    pub fn record_retry(&self, session: &str, kind: &str, passed: bool) {
        self.append(
            "calls.jsonl",
            &json!({"ts": iso(now()), "session": safe(session), "kind": kind, "event": "retry", "retry_passed": passed}).to_string(),
        );
    }
}

pub fn now() -> u64 {
    now_ms() / 1000
}

pub(crate) fn now_ms() -> u64 {
    since_1970(SystemTime::now())
}

pub(crate) fn secs(time: SystemTime) -> u64 {
    since_1970(time) / 1000
}

fn since_1970(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// `2026-12-19T12:00:00Z` from epoch seconds (civil-from-days, no calendar dependency).
pub fn iso(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_save_is_never_seen_half_written() {
        let dir = std::env::temp_dir().join(format!("ragon-advise-store-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = std::sync::Arc::new(Store::new(&dir));
        private_dir(&dir);
        let mut state = State::default();
        for n in 0..400 {
            state.commands.insert(format!("pytest tests/test_{n}.py"), CommandState { rounds: 1, at: n, at_ms: n as u64, advice: "x".repeat(300), told: false });
        }
        store.save("s", &state).unwrap();
        let writer = {
            let (store, state) = (store.clone(), state.clone());
            std::thread::spawn(move || (0..300).for_each(|_| store.save("s", &state).unwrap()))
        };
        let mut torn = 0;
        while !writer.is_finished() {
            if store.load("s").is_err() {
                torn += 1;
            }
        }
        writer.join().unwrap();
        assert_eq!(torn, 0, "a concurrent load saw a cut-off state file");
        assert_eq!(store.load("s").unwrap(), state);
        let leftovers = fs::read_dir(&dir).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().ends_with(".tmp")).count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn the_time_is_written_in_utc() {
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso(1_766_145_600), "2025-12-19T12:00:00Z");
    }
    #[test]
    fn preview_turnover_keeps_the_lease_and_reuses_an_open_file() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let path = home.path().join("turn.preview");
        let mut first = store.preview("turn").unwrap();
        first.append("old advice").unwrap();
        let mut old_reader = fs::File::open(&path).unwrap();
        let old_lease = open_preview_file(&path.with_extension("preview-lock"), true, false).unwrap();
        drop(first);

        let mut next = store.preview("turn").unwrap();
        assert!(matches!(old_lease.try_lock(), Err(fs::TryLockError::WouldBlock)));
        assert_eq!(old_reader.metadata().unwrap().len(), 0);
        next.append("new advice").unwrap();
        let mut contents = String::new();
        old_reader.read_to_string(&mut contents).unwrap();
        assert_eq!(contents, "new advice");
        assert_eq!(store.current_preview("turn").as_deref(), Some("new advice"));
    }

    #[test]
    fn prune_removes_expired_orphans_and_leaves_active_or_recent_previews() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let mut active = store.preview("active").unwrap();
        active.append("in progress").unwrap();
        let old = SystemTime::now() - RETENTION * 2;
        for session in ["active", "orphan", "lease-only", "preview-only", "recent"] {
            for suffix in ["preview", "preview-lock"] {
                if (session == "lease-only" && suffix == "preview")
                    || (session == "preview-only" && suffix == "preview-lock")
                {
                    continue;
                }
                let path = home.path().join(format!("{session}.{suffix}"));
                let file = if session == "active" {
                    open_preview_file(&path, true, false).unwrap()
                } else {
                    fs::File::create(path).unwrap()
                };
                if session != "recent" || suffix == "preview-lock" {
                    file.set_modified(old).unwrap();
                }
            }
        }

        store.prune(RETENTION);
        for session in ["orphan", "lease-only", "preview-only"] {
            for suffix in ["preview", "preview-lock"] {
                assert!(!home.path().join(format!("{session}.{suffix}")).exists());
            }
        }
        assert_eq!(store.current_preview("active").as_deref(), Some("in progress"));
        assert!(home.path().join("active.preview-lock").exists());
        assert!(home.path().join("recent.preview").is_file());
        assert!(home.path().join("recent.preview-lock").is_file());
        assert!(store.preview("orphan").is_some());
    }

    #[test]
    fn a_preview_that_starts_again_shows_only_the_new_words() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let mut preview = store.preview("s").unwrap();
        preview.append("a long first answer").unwrap();
        preview.append("\nnew").unwrap();
        preview.append(" words").unwrap();
        assert_eq!(store.current_preview("s").as_deref(), Some("new words"));
    }

    #[cfg(unix)]
    #[test]
    fn preview_refuses_symlinks_before_truncating() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let target = home.path().join("keep");
        fs::write(&target, "keep me").unwrap();
        std::os::unix::fs::symlink(&target, home.path().join("turn.preview")).unwrap();
        assert!(store.preview("turn").is_none());
        assert_eq!(fs::read_to_string(target).unwrap(), "keep me");
    }

}

/// A transient status line for this hook, distinct from its final JSON on stdout.
pub struct Preview {
    file: fs::File,
    _lease: fs::File,
}

impl Preview {
    /// Adds words. After a line break the answer starts again, and only the new one is kept.
    pub fn append(&mut self, text: &str) -> std::io::Result<()> {
        let text = match text.rsplit_once('\n') {
            Some((_, again)) => {
                self.file.set_len(0)?;
                self.file.rewind()?;
                again
            }
            None => text,
        };
        self.file.write_all(text.as_bytes())
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        let _ = self.file.set_len(0);
    }
}
