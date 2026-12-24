//! What the advisor keeps on the user's machine, and nowhere else: per-session state and log, and
//! the call record (times and outcomes, never content: rulings 47 and 89).
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Session files older than this are removed when the advisor next saves (retention: 30 days; the
/// call record, which holds no content, stays).
pub const RETENTION: Duration = Duration::from_secs(30 * 86_400);
const TRANSCRIPT_LIMIT_MARKER: &str = ".transcript-limit";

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
fn private_dir(dir: &Path) {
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
fn private_file(path: &Path, append: bool) -> Option<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.create(true).write(true);
    if append { options.append(true); } else { options.truncate(true); }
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
    pub advice: String,
    pub told: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub head: String,
    pub consult_at: usize,
    pub diff_hash: String,
    pub commands: BTreeMap<String, CommandState>,
    pub blocked_turns: Vec<usize>,
    /// The last stuck consult, waiting to see whether the command passed afterwards.
    pub pending: Option<(String, String, usize)>,
}

impl State {
    fn to_json(&self) -> Value {
        let commands: serde_json::Map<String, Value> = self
            .commands
            .iter()
            .map(|(k, c)| (k.clone(), json!({"rounds": c.rounds, "at": c.at, "advice": c.advice, "told": c.told})))
            .collect();
        json!({"head": self.head, "consult_at": self.consult_at, "diff_hash": self.diff_hash,
            "commands": commands, "blocked_turns": self.blocked_turns,
            "pending": self.pending.as_ref().map(|(id, key, at)| json!({"call": id, "key": key, "at": at}))})
    }

    fn from_json(value: &Value) -> State {
        let mut state = State {
            head: value["head"].as_str().unwrap_or_default().into(),
            consult_at: value["consult_at"].as_u64().unwrap_or(0) as usize,
            diff_hash: value["diff_hash"].as_str().unwrap_or_default().into(),
            ..State::default()
        };
        if let Some(map) = value["commands"].as_object() {
            for (key, c) in map {
                state.commands.insert(
                    key.clone(),
                    CommandState {
                        rounds: c["rounds"].as_u64().unwrap_or(0) as u32,
                        at: c["at"].as_u64().unwrap_or(0) as usize,
                        advice: c["advice"].as_str().unwrap_or_default().into(),
                        told: c["told"].as_bool().unwrap_or(false),
                    },
                );
            }
        }
        state.blocked_turns =
            value["blocked_turns"].as_array().map(|a| a.iter().filter_map(|v| v.as_u64().map(|n| n as usize)).collect()).unwrap_or_default();
        let p = &value["pending"];
        if let (Some(call), Some(key)) = (p["call"].as_str(), p["key"].as_str()) {
            state.pending = Some((call.into(), key.into(), p["at"].as_u64().unwrap_or(0) as usize));
        }
        state
    }
}

pub struct Store {
    root: PathBuf,
}

fn safe(session: &str) -> String {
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

    pub fn load(&self, session: &str) -> Option<State> {
        let text = fs::read_to_string(self.root.join(format!("{}.state.json", safe(session)))).ok()?;
        Some(State::from_json(&serde_json::from_str(&text).ok()?))
    }

    pub fn save(&self, session: &str, state: &State) {
        private_dir(&self.root);
        let path = self.root.join(format!("{}.state.json", safe(session)));
        // Written beside it and renamed over it, so a hook that reads at the same moment (the next tool
        // call's) sees the old state or the new one, never a cut-off file that resets the session.
        static STAGED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let staging = path.with_extension(format!("json.{}.{}.tmp", std::process::id(), STAGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        let written = private_file(&staging, false).ok_or(()).and_then(|mut file| {
            file.write_all(state.to_json().to_string().as_bytes()).and_then(|()| file.sync_all()).map_err(|_| ())
        });
        if written.and_then(|()| fs::rename(&staging, &path).map_err(|_| ())).is_err() {
            let _ = fs::remove_file(&staging);
        }
        self.prune(RETENTION);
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
            } else if (name.ends_with(".state.json") || name.ends_with(".log") || name.ends_with(TRANSCRIPT_LIMIT_MARKER)) && expired_or_missing(&path, age) {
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

    fn append(&self, name: &str, line: &str) {
        private_dir(&self.root);
        if let Some(mut file) = private_file(&self.root.join(name), true) {
            let _ = writeln!(file, "{line}");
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
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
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
        let mut state = State::default();
        for n in 0..400 {
            state.commands.insert(format!("pytest tests/test_{n}.py"), CommandState { rounds: 1, at: n, advice: "x".repeat(300), told: false });
        }
        store.save("s", &state);
        let writer = {
            let (store, state) = (store.clone(), state.clone());
            std::thread::spawn(move || (0..300).for_each(|_| store.save("s", &state)))
        };
        let mut torn = 0;
        while !writer.is_finished() {
            if store.load("s").is_none() {
                torn += 1;
            }
        }
        writer.join().unwrap();
        assert_eq!(torn, 0, "a concurrent load saw a cut-off state file");
        assert_eq!(store.load("s"), Some(state));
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
