//! The 30-day message log (spec KAKAO_WECHAT KW-6): each message a logged bridge carries, in and out,
//! with its time, sender and chat, for the primary's admins.
//!
//! One JSON line per record in `message-log.jsonl` (0600). Rules:
//! - A record older than 30 days is never returned (`read` filters at read time) and is removed by
//!   the daily `purge`, so a stalled job cannot show an expired record.
//! - Only an admin reads it: `read` takes a [`Reader`], and the one way to get a permitted one is
//!   [`Reader::admin`]; a user, an unauthenticated caller or an unknown role is refused.
//! - Attachments are logged by name and size, never by content. Drafts (partial answers) are not logged.
//! - A failed write never blocks the user's message: it is counted, and the caller reports it once
//!   without the content (`Log::failures`).
//! - The clock is passed in, so a test ages a record past 30 days.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Value, json};

use crate::store::write_private;

/// How long a record is kept (spec KW-6).
pub const KEEP_SECS: u64 = 30 * 24 * 3600;
/// How often the purge runs.
pub const PURGE_EVERY_SECS: u64 = 24 * 3600;
/// A logged text is cut here (characters), so one huge message cannot fill the disk.
pub const TEXT_MAX: usize = 8_000;
/// Adapters whose traffic is logged: the two bridges of this spec and WeCom.
pub const LOGGED: [&str; 3] = ["kakao", "wechat", "wecom"];

/// Whether `chat`'s adapter is logged.
pub fn is_logged(chat: &str) -> bool {
    LOGGED.contains(&crate::hub::adapter_of(chat))
}

/// Which way a message went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    In,
    Out,
}

impl Direction {
    fn word(self) -> &'static str {
        match self {
            Direction::In => "in",
            Direction::Out => "out",
        }
    }
}

/// One record as the admin sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub time: u64,
    pub direction: String,
    pub chat: String,
    pub sender: String,
    pub text: String,
}

/// Permission to read the log. Only [`Reader::admin`] makes one.
pub struct Reader(());

impl Reader {
    /// `role` is the caller's role on the primary (`None` for an unauthenticated caller). Only
    /// `admin` and `owner` read the log; everything else, including a role this code does not know,
    /// is refused.
    pub fn admin(role: Option<&str>) -> Option<Reader> {
        matches!(role, Some("admin" | "owner")).then_some(Reader(()))
    }
}

/// The log file of a chat directory.
pub struct Log {
    path: PathBuf,
    lock: Mutex<()>,
    failures: std::sync::atomic::AtomicU64,
}

impl Log {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("message-log.jsonl")
    }

    pub fn open(dir: &Path) -> Log {
        Log { path: Self::path(dir), lock: Mutex::new(()), failures: std::sync::atomic::AtomicU64::new(0) }
    }

    /// How many appends failed since this log was opened.
    pub fn failures(&self) -> u64 {
        self.failures.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Appends one record. Returns whether it was written; a failure is counted, never raised.
    pub fn record(&self, now: u64, direction: Direction, chat: &str, sender: &str, text: &str) -> bool {
        let text: String = text.chars().take(TEXT_MAX).collect();
        let line = json!({ "t": now, "dir": direction.word(), "chat": chat, "sender": sender, "text": text }).to_string();
        let written = self.append(&line).is_ok();
        if !written {
            self.failures.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        written
    }

    fn append(&self, line: &str) -> std::io::Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(parent) = self.path.parent().filter(|parent| !parent.exists()) {
            crate::store::private_dir(parent)?;
        }
        let mut options = std::fs::OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&self.path)?;
        file.write_all(format!("{line}\n").as_bytes())
    }

    /// The records of the last 30 days, oldest first. A line that is not a record is skipped.
    pub fn read(&self, _reader: &Reader, now: u64) -> Vec<Record> {
        let _guard = self.lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let text = std::fs::read_to_string(&self.path).unwrap_or_default();
        text.lines().filter_map(parse).filter(|record| !expired(record.time, now)).collect()
    }

    /// Removes every record older than 30 days; returns how many went. The file is rewritten
    /// atomically (0600); when the rewrite fails nothing is lost and `read` still hides the expired.
    pub fn purge(&self, now: u64) -> std::io::Result<usize> {
        let _guard = self.lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(err) => return Err(err),
        };
        let mut kept = String::new();
        let mut dropped = 0;
        for line in text.lines() {
            // An unreadable line has no time to keep it by: it goes with the expired.
            match parse(line) {
                Some(record) if !expired(record.time, now) => {
                    kept.push_str(line);
                    kept.push('\n');
                }
                _ => dropped += 1,
            }
        }
        if dropped > 0 {
            write_private(&self.path, &kept)?;
        }
        Ok(dropped)
    }
}

fn expired(time: u64, now: u64) -> bool {
    now.saturating_sub(time) > KEEP_SECS
}

fn parse(line: &str) -> Option<Record> {
    let value: Value = serde_json::from_str(line).ok()?;
    Some(Record {
        time: value.get("t")?.as_u64()?,
        direction: value.get("dir")?.as_str()?.to_string(),
        chat: value.get("chat")?.as_str()?.to_string(),
        sender: value.get("sender")?.as_str()?.to_string(),
        text: value.get("text")?.as_str()?.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-msglog-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const DAY: u64 = 24 * 3600;

    #[test]
    fn kw6_a_record_past_30_days_is_hidden_and_then_purged() {
        let d = dir("age");
        let log = Log::open(&d);
        let t0 = 1_000_000_000;
        assert!(log.record(t0, Direction::In, "wechat:u1", "u1", "old"));
        assert!(log.record(t0 + 20 * DAY, Direction::Out, "wechat:u1", "bot", "new"));
        let admin = Reader::admin(Some("admin")).unwrap();
        // At day 31 the first is past its 30 days; the second is not.
        let now = t0 + 31 * DAY;
        let seen = log.read(&admin, now);
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].text, "new");
        // Hidden at read time even before the daily job ran: the file still holds it.
        assert!(std::fs::read_to_string(Log::path(&d)).unwrap().contains("old"));
        assert_eq!(log.purge(now).unwrap(), 1);
        assert!(!std::fs::read_to_string(Log::path(&d)).unwrap().contains("old"));
        assert_eq!(log.read(&admin, now).len(), 1);
        // Exactly 30 days is still kept.
        assert_eq!(log.read(&admin, t0 + 20 * DAY + 30 * DAY).len(), 1);
        assert_eq!(log.read(&admin, t0 + 20 * DAY + 30 * DAY + 1).len(), 0);
    }

    #[test]
    fn kw6_a_record_holds_time_sender_chat_and_direction() {
        let d = dir("shape");
        let log = Log::open(&d);
        log.record(5, Direction::In, "kakao:K1", "K1", "hello");
        let records = log.read(&Reader::admin(Some("owner")).unwrap(), 6);
        assert_eq!(
            records,
            vec![Record { time: 5, direction: "in".into(), chat: "kakao:K1".into(), sender: "K1".into(), text: "hello".into() }]
        );
    }

    #[test]
    fn kw6_only_an_admin_reads_it_and_the_file_is_private() {
        assert!(Reader::admin(None).is_none());
        assert!(Reader::admin(Some("user")).is_none());
        assert!(Reader::admin(Some("")).is_none());
        assert!(Reader::admin(Some("Admin")).is_none());
        assert!(Reader::admin(Some("admin")).is_some());
        let d = dir("mode");
        Log::open(&d).record(1, Direction::In, "wechat:a", "a", "x");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(Log::path(&d)).unwrap().permissions().mode() & 0o777, 0o600);
            Log::open(&d).purge(1 + 40 * DAY).unwrap();
            assert_eq!(std::fs::metadata(Log::path(&d)).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn kw6_a_long_text_is_cut_and_a_failed_write_is_counted_not_raised() {
        let d = dir("cut");
        let log = Log::open(&d);
        log.record(1, Direction::In, "wechat:a", "a", &"x".repeat(TEXT_MAX + 500));
        let records = log.read(&Reader::admin(Some("admin")).unwrap(), 2);
        assert_eq!(records[0].text.chars().count(), TEXT_MAX);
        let blocker = d.join("blocker");
        std::fs::write(&blocker, "x").unwrap();
        let broken = Log { path: blocker.join("log"), lock: Mutex::new(()), failures: Default::default() };
        assert!(!broken.record(1, Direction::In, "wechat:a", "a", "x"));
        assert_eq!(broken.failures(), 1);
    }

    #[test]
    fn kw6_only_the_bridges_of_the_spec_are_logged() {
        assert!(is_logged("kakao:K1") && is_logged("wechat:u") && is_logged("wecom:c/u"));
        assert!(!is_logged("telegram:5") && !is_logged("matrix:!r:s") && !is_logged("bare"));
    }
}
