//! Limits and records for groups (MESSENGER_GROUPS GR-11, GR-12, GR-14, GR-15).
//!
//! The rate limiter counts answers-only turns per messenger user and per group; the size rules cut
//! a tagged message and refuse a big file; the admin log (`group-log.jsonl`) holds each tagged
//! message and answer for 30 days with the sender's id and role, and a daily purge removes the aged
//! lines. Refusals are lines in `group-admin.log`, read back per group for the Admin UI. Every
//! function takes the time as an argument, so a test moves the clock.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;

use serde_json::Value;
use serde_json::json;

/// Answers-only turns allowed per user per hour (owner answer Q120).
pub const USER_PER_HOUR: usize = 10;
/// Answers-only turns allowed per group per hour.
pub const GROUP_PER_HOUR: usize = 60;
const HOUR: u64 = 3600;
/// Characters of one tagged message that reach the model (GR-12).
pub const MODEL_CHARS: usize = 8000;
/// The largest file one item may be, on every messenger (KW-1, owner answer Q58).
pub const FILE_LIMIT: u64 = 20 * 1024 * 1024;
/// How long the admin log keeps a line (KW-6, owner answer Q60).
pub const RETENTION_SECS: u64 = 30 * 24 * HOUR;
/// How often the purge runs.
pub const PURGE_EVERY_SECS: u64 = 24 * HOUR;

/// The one line a burst over the limit gets, once an hour per group (GR-11).
pub const RATE_LIMITED: &str = "That is more questions than I take from this group for now: please try again in an hour.";

/// The line a file over the cap gets (KW-1).
pub const FILE_TOO_BIG: &str = "That file is over 20 MB, the most I take on any messenger, so I did not read it.";

/// What the limiter says about one answers-only turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admit {
    Yes,
    /// Over a limit; `tell` is true when the one line for this hour is still owed.
    No { tell: bool },
}

/// Answers-only turns seen in the last hour, per user and per group, and when each group was last told.
#[derive(Debug, Default)]
pub struct Limiter {
    users: HashMap<String, VecDeque<u64>>,
    groups: HashMap<String, VecDeque<u64>>,
    told: HashMap<String, u64>,
}

fn within(window: &mut VecDeque<u64>, now: u64) {
    while window.front().is_some_and(|at| now.saturating_sub(*at) >= HOUR) {
        window.pop_front();
    }
}

impl Limiter {
    /// Counts one answers-only turn of `sender` in `chat` at `now`; a refused turn is not counted.
    pub fn admit(&mut self, chat: &str, sender: &str, now: u64) -> Admit {
        if chat.len() > 256 || sender.len() > 256 { return Admit::No { tell: false }; }
        let user_key = format!("{}\u{1f}{sender}", crate::hub::adapter_of(chat));
        if (!self.users.contains_key(&user_key) && self.users.len() >= 4096) || (!self.groups.contains_key(chat) && self.groups.len() >= 4096) { return Admit::No { tell: false }; }
        within(self.users.entry(user_key.clone()).or_default(), now);
        within(self.groups.entry(chat.to_string()).or_default(), now);
        if self.users[&user_key].len() >= USER_PER_HOUR || self.groups[chat].len() >= GROUP_PER_HOUR {
            let tell = self.told.get(chat).is_none_or(|at| now.saturating_sub(*at) >= HOUR);
            if tell {
                self.told.insert(chat.to_string(), now);
            }
            return Admit::No { tell };
        }
        self.users.get_mut(&user_key).map(|w| w.push_back(now));
        self.groups.get_mut(chat).map(|w| w.push_back(now));
        Admit::Yes
    }
}

impl Limiter {
    /// Drops the keys whose windows are empty at `now` and the told marks an hour old, so idle
    /// users and groups cost nothing.
    pub fn sweep(&mut self, now: u64) {
        for windows in [&mut self.users, &mut self.groups] {
            windows.retain(|_, window| {
                within(window, now);
                !window.is_empty()
            });
        }
        self.told.retain(|_, at| now.saturating_sub(*at) < HOUR);
    }

    /// How many keys are held (for the sweep's test).
    pub fn held(&self) -> usize {
        self.users.len() + self.groups.len() + self.told.len()
    }
}

/// The messenger's own message length, in characters.
pub fn message_limit(adapter: &str) -> usize {
    match adapter {
        "telegram" => crate::telegram::MESSAGE_LIMIT,
        "discord" => 2000,
        _ => MODEL_CHARS,
    }
}

/// A tagged message cut at the messenger's limit and at 8,000 characters (GR-12).
pub fn cut_for_model(adapter: &str, text: &str) -> String {
    text.chars().take(message_limit(adapter).min(MODEL_CHARS)).collect()
}

/// The refusal line for a file of `bytes`, or `None` when it is within the cap (GR-12, KW-1).
pub fn file_check(bytes: u64) -> Option<&'static str> {
    (bytes > FILE_LIMIT).then_some(FILE_TOO_BIG)
}

/// Which way a logged message went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    In,
    Out,
}

const RECORD_LIMIT: usize = 64 * 1024;
const PAGE_RECORDS: usize = 32;
const MAX_SCANNED: usize = 256;
const MESSAGE_LOG: &str = "group-log.jsonl";
const ADMIN_LOG: &str = "group-admin.log";

fn invalid_log() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid or oversized group log record")
}

fn append(dir: &Path, name: &str, line: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(line)?;
    bytes.push(b'\n');
    if bytes.len() > RECORD_LIMIT { return Err(invalid_log()); }
    crate::groups::Groups::locked(dir, |_| {
        let mut file = crate::groups::private_file(&dir.join(name), OpenOptions::new().create(true).append(true))?;
        file.write_all(&bytes)
    })
}

/// Records a tagged message or answer, within the same limits used by the reader.
pub fn record(dir: &Path, now: u64, chat: &str, sender: &str, role: &str, way: Way, text: &str) {
    if chat.len() > 256 || sender.len() > 256 || role.len() > 64 || text.len() > 32_000 { return; }
    let way = if way == Way::In { "in" } else { "out" };
    if let Err(e) = append(dir, MESSAGE_LOG, &json!({ "at": now, "chat": chat, "sender": sender, "role": role, "way": way, "text": text })) {
        eprintln!("ragon chat: could not record group message: {e}");
    }
}

/// Records refusal metadata, without message text.
pub fn refusal(dir: &Path, now: u64, chat: &str, sender: &str, kind: &str) {
    if chat.len() > 256 || sender.len() > 256 || kind.len() > 128 { return; }
    if let Err(e) = append(dir, ADMIN_LOG, &json!({ "at": now, "change": "refusal", "kind": kind, "chat": chat, "user": sender })) {
        eprintln!("ragon chat: could not record group refusal: {e}");
    }
}

fn open_log(dir: &Path, name: &str) -> io::Result<Option<File>> {
    match crate::groups::private_file(&dir.join(name), OpenOptions::new().read(true)) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn read_record(reader: &mut BufReader<File>, bytes: &mut Vec<u8>) -> io::Result<Option<Value>> {
    bytes.clear();
    let count = reader.take((RECORD_LIMIT + 1) as u64).read_until(b'\n', bytes)?;
    if count == 0 { return Ok(None); }
    if count > RECORD_LIMIT || bytes.last() != Some(&b'\n') { return Err(invalid_log()); }
    Ok(Some(serde_json::from_slice(bytes)?))
}

/// A bounded page and the byte offset for the next call.
#[derive(Debug, Default)]
pub struct Page {
    pub entries: Vec<Value>,
    pub next: Option<u64>,
}

fn page(dir: &Path, name: &str, chat: &str, offset: u64) -> io::Result<Page> {
    let Some(file) = open_log(dir, name)? else { return Ok(Page::default()) };
    let end = file.metadata()?.len();
    if offset > end { return Err(invalid_log()); }
    let mut reader = BufReader::new(file);
    if offset > 0 {
        reader.seek(SeekFrom::Start(offset - 1))?;
        let mut last = [0];
        reader.read_exact(&mut last)?;
        if last != [b'\n'] { return Err(invalid_log()); }
    }
    let mut result = Page::default();
    let mut pos = offset;
    let mut bytes = Vec::new();
    for _ in 0..MAX_SCANNED {
        if pos >= end || result.entries.len() == PAGE_RECORDS { break; }
        let Some(row) = read_record(&mut reader, &mut bytes)? else { break };
        pos += bytes.len() as u64;
        if row["chat"].as_str() == Some(chat) { result.entries.push(row); }
    }
    result.next = (pos < end).then_some(pos);
    Ok(result)
}

pub fn admin_page(dir: &Path, chat: &str, offset: u64) -> io::Result<Page> { page(dir, ADMIN_LOG, chat, offset) }
pub fn log_page(dir: &Path, chat: &str, offset: u64) -> io::Result<Page> { page(dir, MESSAGE_LOG, chat, offset) }

/// First page of the group admin history.
pub fn admin_lines(dir: &Path, chat: &str) -> Vec<Value> {
    admin_page(dir, chat, 0).map(|page| page.entries).unwrap_or_default()
}

/// First page of the group message history.
pub fn log_lines(dir: &Path, chat: &str) -> Vec<Value> {
    log_page(dir, chat, 0).map(|page| page.entries).unwrap_or_default()
}

/// Rewrites the journal only after every retained record has been copied successfully.
pub fn purge(dir: &Path, now: u64) -> io::Result<usize> {
    purge_with(dir, now, |from, to| std::fs::rename(from, to))
}

fn purge_with(dir: &Path, now: u64, replace: impl FnOnce(&Path, &Path) -> io::Result<()>) -> io::Result<usize> {
    if open_log(dir, MESSAGE_LOG)?.is_none() { return Ok(0); }
    crate::groups::Groups::locked(dir, |_| {
        let Some(source) = open_log(dir, MESSAGE_LOG)? else { return Ok(0) };
        let mut reader = BufReader::new(source);
        let tmp = dir.join(format!(".group-log.{}.tmp", ragon_web_server::auth::random_hex(16)));
        let mut out = crate::groups::private_file(&tmp, OpenOptions::new().create_new(true).write(true))?;
        let result = (|| {
            let mut gone = 0usize;
            let mut bytes = Vec::new();
            while let Some(row) = read_record(&mut reader, &mut bytes)? {
                let at = row["at"].as_u64().ok_or_else(invalid_log)?;
                if now.saturating_sub(at) <= RETENTION_SECS { out.write_all(&bytes)?; } else { gone += 1; }
            }
            if gone > 0 {
                out.sync_all()?;
                drop(out);
                drop(reader);
                replace(&tmp, &dir.join(MESSAGE_LOG))?;
                #[cfg(unix)]
                File::open(dir)?.sync_all()?;
            }
            Ok(gone)
        })();
        if result.as_ref().is_err() || matches!(result, Ok(0)) { let _ = std::fs::remove_file(tmp); }
        result
    })
}

/// Runs at most one retention rewrite; failed attempts are retried after one minute.
#[derive(Debug, Default)]
pub struct Retention {
    next_purge: u64,
    purge_work: Option<(u64, std::sync::mpsc::Receiver<bool>)>,
}

impl Retention {
    pub fn tick(&mut self, dir: &Path, now: u64) {
        use std::sync::mpsc::TryRecvError;
        if let Some((started, result)) = &self.purge_work {
            let delay = match result.try_recv() {
                Ok(true) => PURGE_EVERY_SECS,
                Ok(false) | Err(TryRecvError::Disconnected) => 60,
                Err(TryRecvError::Empty) => return,
            };
            self.next_purge = started.saturating_add(delay);
            self.purge_work = None;
        }
        if now < self.next_purge { return; }
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        let dir = dir.to_path_buf();
        let started = std::thread::Builder::new().name("group-retention".into()).spawn(move || {
            let result = purge(&dir, now);
            if let Err(e) = &result { eprintln!("ragon chat: group retention failed: {e}"); }
            let _ = send.send(result.is_ok());
        });
        match started {
            Ok(_) => self.purge_work = Some((now, receive)),
            Err(e) => {
                self.next_purge = now.saturating_add(60);
                eprintln!("ragon chat: could not start group retention: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_gets_one_line_an_hour_and_the_window_slides() {
        let mut limiter = Limiter::default();
        for i in 0..USER_PER_HOUR as u64 {
            assert_eq!(limiter.admit("telegram:-1", "7", 1000 + i), Admit::Yes);
        }
        assert_eq!(limiter.admit("telegram:-1", "7", 1100), Admit::No { tell: true });
        assert_eq!(limiter.admit("telegram:-1", "7", 1101), Admit::No { tell: false });
        // Another user in the group is not held by the first user's count.
        assert_eq!(limiter.admit("telegram:-1", "8", 1102), Admit::Yes);
        // An hour on, the user may ask again; the line is owed again only for a new burst.
        assert_eq!(limiter.admit("telegram:-1", "7", 1000 + HOUR + 20), Admit::Yes);
    }

    #[test]
    fn idle_keys_are_swept() {
        let mut limiter = Limiter::default();
        for i in 0..30 {
            limiter.admit("telegram:-1", &format!("u{i}"), 100);
        }
        assert!(limiter.held() >= 31);
        limiter.sweep(100 + 10);
        assert!(limiter.held() >= 31, "still inside the hour");
        limiter.sweep(100 + HOUR);
        assert_eq!(limiter.held(), 0);
    }

    #[test]
    fn the_group_has_its_own_cap_across_users() {
        let mut limiter = Limiter::default();
        for i in 0..GROUP_PER_HOUR {
            assert_eq!(limiter.admit("matrix:!g", &format!("u{i}"), 50), Admit::Yes);
        }
        assert_eq!(limiter.admit("matrix:!g", "new", 60), Admit::No { tell: true });
        assert_eq!(limiter.admit("matrix:!other", "new", 60), Admit::Yes);
    }

    #[test]
    fn size_rules_cut_and_refuse() {
        let long = "é".repeat(9000);
        assert_eq!(cut_for_model("matrix", &long).chars().count(), 8000);
        assert_eq!(cut_for_model("telegram", &long).chars().count(), 4000);
        assert_eq!(cut_for_model("discord", "short"), "short");
        assert_eq!(file_check(FILE_LIMIT), None);
        assert!(file_check(FILE_LIMIT + 1).is_some());
    }

    #[test]
    fn a_record_is_gone_after_thirty_days() {
        let dir = std::env::temp_dir().join(format!("ragon-grouplog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let day = 24 * HOUR;
        record(&dir, 10 * day, "matrix:!a", "@u:n", "member", Way::In, "old question");
        record(&dir, 39 * day, "matrix:!a", "@u:n", "member", Way::Out, "newer answer");
        assert_eq!(purge(&dir, 41 * day).unwrap(), 1);
        let kept = log_lines(&dir, "matrix:!a");
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0]["way"], "out");
        assert!(!std::fs::read_to_string(dir.join("group-log.jsonl")).unwrap().contains("old question"));
        assert_eq!(purge(&dir, 41 * day).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn bounded_pages_resume_across_other_groups() {
        let dir = std::env::temp_dir().join(format!("group-pages-{}", ragon_web_server::auth::random_hex(10)));
        std::fs::create_dir(&dir).unwrap();
        let mut file = File::create(dir.join(MESSAGE_LOG)).unwrap();
        for i in 0..(MAX_SCANNED + PAGE_RECORDS + 2) {
            let chat = if i < MAX_SCANNED { "other" } else { "wanted" };
            writeln!(file, "{}", json!({"chat":chat,"at":i})).unwrap();
        }
        drop(file);
        let first = log_page(&dir, "wanted", 0).unwrap();
        assert!(first.entries.is_empty());
        let next = log_page(&dir, "wanted", first.next.unwrap()).unwrap();
        assert_eq!(next.entries.len(), PAGE_RECORDS);
        assert!(next.entries.iter().all(|value| value["chat"] == "wanted"));
        let last = log_page(&dir, "wanted", next.next.unwrap()).unwrap();
        assert_eq!(last.entries.len(), 2);
        assert_eq!(last.next, None);
        assert!(log_page(&dir, "wanted", 2).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_replacement_preserves_log_and_next_attempt_recovers() {
        let dir = std::env::temp_dir().join(format!("group-retry-{}", ragon_web_server::auth::random_hex(10)));
        record(&dir, 1, "chat", "member", "member", Way::In, "expired");
        record(&dir, RETENTION_SECS + 10, "chat", "member", "member", Way::In, "keep");
        let path = dir.join(MESSAGE_LOG);
        let original = std::fs::read(&path).unwrap();
        let failure = purge_with(&dir, RETENTION_SECS + 10, |_, _| Err(io::Error::other("write unavailable")));
        assert!(failure.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(purge(&dir, RETENTION_SECS + 10).unwrap(), 1);
        assert_eq!(log_lines(&dir, "chat")[0]["text"], "keep");
        std::fs::write(&path, vec![b'x'; RECORD_LIMIT + 1]).unwrap();
        assert!(log_page(&dir, "chat", 0).is_err());
        assert!(purge(&dir, RETENTION_SECS + 10).is_err());
        assert_eq!(std::fs::metadata(path).unwrap().len(), (RECORD_LIMIT + 1) as u64);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn limiter_refuses_new_keys_at_capacity() {
        let mut limiter = Limiter::default();
        for i in 0..4096 { assert_eq!(limiter.admit(&format!("chat:{i}"), &i.to_string(), 0), Admit::Yes); }
        let held = limiter.held();
        assert_eq!(limiter.admit("chat:extra", "extra", 0), Admit::No { tell: false });
        assert_eq!(limiter.held(), held);
        limiter.sweep(HOUR);
        assert_eq!(limiter.admit("chat:extra", "extra", HOUR), Admit::Yes);
    }

    #[test]
    fn retention_retries_failure_after_one_minute() {
        let dir = std::env::temp_dir().join(format!("group-backoff-{}", ragon_web_server::auth::random_hex(10)));
        let (send, receive) = std::sync::mpsc::channel();
        send.send(false).unwrap();
        let mut job = Retention { next_purge: 0, purge_work: Some((100, receive)) };
        job.tick(&dir, 120);
        assert!(job.purge_work.is_none());
        assert_eq!(job.next_purge, 160);
        job.tick(&dir, 160);
        let (_, outcome) = job.purge_work.take().expect("a new attempt was scheduled");
        assert!(outcome.recv_timeout(std::time::Duration::from_secs(2)).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn journal_refuses_symlinks_and_oversized_messages() {
        let dir = std::env::temp_dir().join(format!("group-journal-{}", ragon_web_server::auth::random_hex(10)));
        std::fs::create_dir(&dir).unwrap();
        let marker = dir.join("marker");
        std::fs::write(&marker, b"unchanged").unwrap();
        std::os::unix::fs::symlink(&marker, dir.join(MESSAGE_LOG)).unwrap();
        record(&dir, 1, "chat", "member", "member", Way::In, "message");
        assert!(log_page(&dir, "chat", 0).is_err());
        assert!(purge(&dir, 5).is_err());
        assert_eq!(std::fs::read(&marker).unwrap(), b"unchanged");
        std::fs::remove_file(dir.join(MESSAGE_LOG)).unwrap();
        record(&dir, 1, "chat", "member", "member", Way::In, &"x".repeat(32_001));
        assert!(!dir.join(MESSAGE_LOG).exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

}
