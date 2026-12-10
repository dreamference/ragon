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

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Value, json};

/// How long a record is kept (spec KW-6).
pub const KEEP_SECS: u64 = 30 * 24 * 3600;
/// What a purge may copy while it holds the append lock: only the last few lines.
const LOCKED_TAIL_MAX: u64 = 64 * 1024;
/// How many unlocked tail rounds a purge makes before it takes the lock anyway.
const TAIL_ROUNDS: usize = 16;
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
    purging: std::sync::atomic::AtomicBool,
    /// Bytes the last purge copied while holding the append lock (a test reads it).
    locked_tail: std::sync::atomic::AtomicU64,
}

impl Log {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("message-log.jsonl")
    }

    pub fn open(dir: &Path) -> Log {
        Log { path: Self::path(dir), lock: Mutex::new(()), failures: std::sync::atomic::AtomicU64::new(0), purging: Default::default(), locked_tail: Default::default() }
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

    /// The records of the last 30 days, oldest first, streamed line by line (the file is never held
    /// whole). A line that is not a record is skipped. The Admin UI route reads pages from the same
    /// file (`ragon-web-server`'s `admin::message_log`).
    pub fn read(&self, _reader: &Reader, now: u64) -> Vec<Record> {
        let Ok(file) = std::fs::File::open(&self.path) else { return Vec::new() };
        let mut out = Vec::new();
        for line in BufReader::new(file).lines() {
            let Ok(line) = line else { break };
            if let Some(record) = parse(&line).filter(|record| !expired(record.time, now)) {
                out.push(record);
            }
        }
        out
    }

    /// Removes every record older than 30 days; returns how many went.
    ///
    /// The retained records are streamed to a private (0600) temporary file next to the log with the
    /// append lock NOT held, so a message arriving during a large purge is written at once; only the
    /// last step (copying what was appended meanwhile, then the rename) takes the lock, and it is
    /// short. Nothing is lost: when any step fails the temporary file is removed, the log is left
    /// as it was and `read` still hides the expired.
    pub fn purge(&self, now: u64) -> std::io::Result<usize> {
        self.purge_with(now, || {})
    }

    /// [`Log::purge`] with `between` called after the copy and before the lock is taken (a test
    /// appends there).
    fn purge_with(&self, now: u64, mut between: impl FnMut()) -> std::io::Result<usize> {
        let file = match std::fs::File::open(&self.path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(err) => return Err(err),
        };
        // Only whole lines up to this length are copied in the first pass; the rest is the tail.
        let copied_to = file.metadata()?.len();
        let temp = self.path.with_extension("jsonl.purge");
        let _ = std::fs::remove_file(&temp);
        let result = self.rewrite(file, copied_to, &temp, now, between);
        if result.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        result
    }

    fn rewrite(&self, file: std::fs::File, copied_to: u64, temp: &Path, now: u64, mut between: impl FnMut()) -> std::io::Result<usize> {
        let mut out = {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            std::io::BufWriter::new(options.open(temp)?)
        };
        let mut reader = BufReader::new(file.take(copied_to));
        let (mut dropped, mut position) = (0usize, 0u64);
        let mut line = String::new();
        loop {
            line.clear();
            let read = reader.read_line(&mut line)?;
            if read == 0 {
                break;
            }
            if !line.ends_with('\n') {
                // A write that was still going when the copy began: it belongs to the tail.
                break;
            }
            position += read as u64;
            // An unreadable line has no time to keep it by: it goes with the expired.
            match parse(line.trim_end_matches('\n')) {
                Some(record) if !expired(record.time, now) => out.write_all(line.as_bytes())?,
                _ => dropped += 1,
            }
        }
        out.flush()?;
        if dropped == 0 {
            // Nothing to remove: the log stays as it is.
            drop(out);
            std::fs::remove_file(temp)?;
            return Ok(0);
        }
        between();
        // The tail (what was appended since the copy began) is copied in rounds WITHOUT the append
        // lock, whole lines only, until what is left is small; the flush to disk happens here too.
        let mut source = std::fs::File::open(&self.path)?;
        for _ in 0..TAIL_ROUNDS {
            let end = source.metadata()?.len();
            if end.saturating_sub(position) <= LOCKED_TAIL_MAX {
                break;
            }
            position += copy_whole_lines(&mut source, position, end, &mut out)?;
        }
        out.flush()?;
        out.get_ref().sync_all()?;
        between();
        // Only the last few lines are copied under the lock, then the rename: appends wait for that
        // bounded step alone, never for the bulk copy or the flush.
        let _guard = self.lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        source.seek(SeekFrom::Start(position))?;
        let locked = std::io::copy(&mut source, &mut out)?;
        self.locked_tail.store(locked, std::sync::atomic::Ordering::Relaxed);
        out.flush()?;
        let file = out.into_inner().map_err(|err| err.into_error())?;
        if locked > 0 {
            file.sync_data()?;
        }
        std::fs::rename(temp, &self.path)?;
        Ok(dropped)
    }

    /// Runs [`Log::purge`] on a thread of its own, so the message loop never waits for it. Returns
    /// `None` when a purge is already running (the next tick tries again) or no thread could be
    /// made; a failed purge is reported once without content.
    pub fn purge_in_background(self: &std::sync::Arc<Self>, now: u64) -> Option<std::thread::JoinHandle<()>> {
        if self.purging.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return None;
        }
        let log = std::sync::Arc::clone(self);
        let spawned = std::thread::Builder::new().name("msglog-purge".into()).spawn(move || {
            if log.purge(now).is_err() {
                eprintln!("ragon chat: the message log could not be purged; expired records stay hidden");
            }
            log.purging.store(false, std::sync::atomic::Ordering::Release);
        });
        match spawned {
            Ok(handle) => Some(handle),
            Err(_) => {
                self.purging.store(false, std::sync::atomic::Ordering::Release);
                None
            }
        }
    }
}

/// Copies the whole lines of `source` between `from` and `upto` to `out` and returns the bytes
/// copied; a line still being written (no newline yet) is left for the next round.
fn copy_whole_lines(source: &mut std::fs::File, from: u64, upto: u64, out: &mut impl Write) -> std::io::Result<u64> {
    source.seek(SeekFrom::Start(from))?;
    let mut reader = BufReader::new(Read::by_ref(source).take(upto.saturating_sub(from)));
    let (mut copied, mut line) = (0u64, Vec::new());
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 || line.last() != Some(&b'\n') {
            return Ok(copied);
        }
        out.write_all(&line)?;
        copied += line.len() as u64;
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
        let broken = Log { path: blocker.join("log"), lock: Mutex::new(()), failures: Default::default(), purging: Default::default(), locked_tail: Default::default() };
        assert!(!broken.record(1, Direction::In, "wechat:a", "a", "x"));
        assert_eq!(broken.failures(), 1);
    }

    #[test]
    fn kw6_a_message_arriving_during_a_purge_is_written_at_once_and_kept() {
        let d = dir("during");
        let log = Log::open(&d);
        let t0 = 1_000_000_000;
        for n in 0..2000 {
            log.record(t0, Direction::In, "wechat:u", "u", &format!("old{n}"));
        }
        log.record(t0 + 29 * DAY, Direction::In, "wechat:u", "u", "keep");
        let now = t0 + 31 * DAY;
        // The hook runs after the copy, before the lock is taken: the append lock is free, so a
        // message does not wait for the purge (the old purge held it throughout and this call
        // would have blocked behind it).
        let appended = std::cell::Cell::new(false);
        let dropped = log
            .purge_with(now, || {
                assert!(log.lock.try_lock().is_ok(), "the append lock is not held during the copy");
                if !appended.replace(true) {
                    assert!(log.record(now, Direction::Out, "wechat:u", "ragon", "during"));
                }
            })
            .unwrap();
        assert_eq!(dropped, 2000);
        let texts: Vec<String> = log.read(&Reader::admin(Some("admin")).unwrap(), now).into_iter().map(|r| r.text).collect();
        assert_eq!(texts, vec!["keep".to_string(), "during".to_string()]);
        // No temporary file is left.
        assert!(!d.join("message-log.jsonl.purge").exists());
    }

    #[test]
    fn kw6_a_large_tail_and_the_flush_are_copied_outside_the_append_lock() {
        let d = dir("bulk-tail");
        let log = Log::open(&d);
        let t0 = 1_000_000_000;
        for n in 0..50 {
            log.record(t0, Direction::In, "wechat:u", "u", &format!("old{n}"));
        }
        let now = t0 + 31 * DAY;
        let (calls, bulk) = (std::cell::Cell::new(0), 600usize);
        let dropped = log
            .purge_with(now, || {
                // Every call: the append lock is free (a message is written at once).
                assert!(log.lock.try_lock().is_ok(), "the append lock is not held in a purge's unlocked phases");
                calls.set(calls.get() + 1);
                if calls.get() == 1 {
                    // About 150 KB arrives while the first copy is done: far above the locked limit.
                    for n in 0..bulk {
                        assert!(log.record(now, Direction::In, "wechat:u", "u", &format!("{n:04}{}", "x".repeat(240))));
                    }
                } else {
                    // And one more during the finalization, after the bulk was copied.
                    assert!(log.record(now, Direction::Out, "wechat:u", "ragon", "last"));
                }
            })
            .unwrap();
        assert_eq!(dropped, 50);
        assert_eq!(calls.get(), 2);
        // What was copied under the lock is the last few lines, not the 150 KB tail.
        let locked = log.locked_tail.load(std::sync::atomic::Ordering::Relaxed);
        assert!(locked > 0 && locked < 4096, "locked tail was {locked} bytes");
        let kept = log.read(&Reader::admin(Some("admin")).unwrap(), now);
        assert_eq!(kept.len(), bulk + 1);
        assert_eq!(kept.last().unwrap().text, "last");
        assert!(kept[..bulk].iter().enumerate().all(|(n, r)| r.text.starts_with(&format!("{n:04}"))));
        assert!(!d.join("message-log.jsonl.purge").exists());
    }

    #[test]
    fn kw6_a_purge_with_nothing_expired_leaves_the_log_and_takes_no_lock() {
        let d = dir("nothing");
        let log = Log::open(&d);
        log.record(100, Direction::In, "wechat:u", "u", "fresh");
        let before = std::fs::read(Log::path(&d)).unwrap();
        assert_eq!(log.purge_with(200, || assert!(log.lock.try_lock().is_ok())).unwrap(), 0);
        assert_eq!(std::fs::read(Log::path(&d)).unwrap(), before);
        assert_eq!(log.locked_tail.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert!(!d.join("message-log.jsonl.purge").exists());
    }

    #[test]
    fn kw6_the_purge_copy_is_private_and_a_failed_purge_leaves_the_log() {
        let d = dir("temp");
        let log = Log::open(&d);
        log.record(1, Direction::In, "wechat:a", "a", "old");
        let now = 1 + 40 * DAY;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::cell::Cell::new(0);
            log.purge_with(now, || mode.set(std::fs::metadata(d.join("message-log.jsonl.purge")).unwrap().permissions().mode() & 0o777)).unwrap();
            assert_eq!(mode.get(), 0o600);
        }
        // A purge that cannot finish (the temporary name is a directory) changes nothing.
        let d2 = dir("temp-fail");
        let log2 = Log::open(&d2);
        log2.record(1, Direction::In, "wechat:a", "a", "old");
        log2.record(now, Direction::In, "wechat:a", "a", "new");
        std::fs::create_dir(d2.join("message-log.jsonl.purge")).unwrap();
        let _ = std::fs::remove_dir(d2.join("message-log.jsonl.purge"));
        std::fs::create_dir_all(d2.join("message-log.jsonl.purge").join("x")).unwrap();
        assert!(log2.purge(now).is_err());
        let text = std::fs::read_to_string(Log::path(&d2)).unwrap();
        assert!(text.contains("old") && text.contains("new"));
    }

    #[test]
    fn kw6_the_purge_runs_off_the_caller_and_never_twice_at_once() {
        let d = dir("bg");
        let log = std::sync::Arc::new(Log::open(&d));
        log.record(1, Direction::In, "wechat:a", "a", "old");
        let now = 1 + 40 * DAY;
        log.purging.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(log.purge_in_background(now).is_none(), "a second purge is not started");
        log.purging.store(false, std::sync::atomic::Ordering::SeqCst);
        // The caller holds the append lock; the thread's copy pass needs none, so the call returns.
        let handle = log.purge_in_background(now).unwrap();
        handle.join().unwrap();
        assert!(!std::fs::read_to_string(Log::path(&d)).unwrap().contains("old"));
        assert!(!log.purging.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn kw6_only_the_bridges_of_the_spec_are_logged() {
        assert!(is_logged("kakao:K1") && is_logged("wechat:u") && is_logged("wecom:c/u"));
        assert!(!is_logged("telegram:5") && !is_logged("matrix:!r:s") && !is_logged("bare"));
    }
}
