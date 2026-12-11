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
use ragon_web_server::admin::message_log;
use ragon_web_server::message_log_files::{LogDir, MAX_LINE};
use std::fs::File;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;

/// How long a record is kept (spec KW-6).
pub const KEEP_SECS: u64 = message_log::KEEP_SECS;
/// What a purge may copy while it holds the append lock: only the last few lines.
const LOCKED_TAIL_MAX: u64 = 64 * 1024;
/// How many unlocked tail rounds a purge makes before deferring a busy rotation.
const TAIL_ROUNDS: usize = 16;
/// How often the purge runs.
pub const PURGE_EVERY_SECS: u64 = 24 * 3600;
/// A logged text is cut here (characters), so one huge message cannot fill the disk.
pub const TEXT_MAX: usize = message_log::TEXT_CHARS;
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

pub use message_log::Record;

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
    next_purge: AtomicU64,
    failures: std::sync::atomic::AtomicU64,
    purging: std::sync::atomic::AtomicBool,
    /// Bytes the last purge copied while holding the append lock (a test reads it).
    locked_tail: std::sync::atomic::AtomicU64,
}

impl Log {
    pub fn path(dir: &Path) -> PathBuf {
        message_log::path(dir)
    }

    pub fn open(dir: &Path) -> Log {
        Log { path: Self::path(dir), next_purge: Default::default(), failures: std::sync::atomic::AtomicU64::new(0), purging: Default::default(), locked_tail: Default::default() }
    }

    /// How many appends failed since this log was opened.
    pub fn failures(&self) -> u64 {
        self.failures.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Appends one record. Returns whether it was written; a failure is counted, never raised.
    pub fn record(&self, now: u64, direction: Direction, chat: &str, sender: &str, text: &str) -> bool {
        let written = chat.len() <= message_log::ID_BYTES && sender.len() <= message_log::ID_BYTES && {
            let text: String = text.chars().take(TEXT_MAX).collect();
            let line = json!({ "t": now, "dir": direction.word(), "chat": chat, "sender": sender, "text": text }).to_string();
            self.append(&line).is_ok()
        };
        if !written {
            self.failures.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| Some(n.saturating_add(1))).ok();
        }
        written
    }

    fn dir(&self) -> &Path {
        self.path.parent().expect("log is in a chat directory")
    }

    fn append(&self, line: &str) -> io::Result<()> {
        let dir = match LogDir::open(self.dir()) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let mut builder = std::fs::DirBuilder::new();
                #[cfg(unix)]
                std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
                // The chat root's parent is the configured application home.
                match builder.create(self.dir()) {
                    Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                    _ => LogDir::open(self.dir())?,
                }
            }
            result => result?,
        };
        let _writer = dir.writer()?;
        dir.append()?.write_all(format!("{line}\n").as_bytes())
    }

    /// Convenience reader for small logs. Use the paginated admin route for larger logs.
    /// A read error or a result above five pages returns no partial history.
    pub fn read(&self, _reader: &Reader, now: u64) -> Vec<Record> {
        let mut records = Vec::new();
        let mut offset = 0;
        for _ in 0..5 {
            let Ok((page, next)) = message_log::records(self.dir(), now, offset, message_log::MAX_PAGE) else { break };
            records.extend(page);
            let Some(next) = next else { return records };
            offset = next;
        }
        Vec::new()
    }

    /// Stream a snapshot to a private sibling, then replace the live log atomically.
    pub fn purge(&self, now: u64) -> io::Result<usize> {
        self.purge_with(now, || {})
    }

    fn purge_with(&self, now: u64, between: impl FnMut()) -> io::Result<usize> {
        self.purge_with_sync(now, between, File::sync_all)
    }

    fn purge_with_sync(&self, now: u64, mut between: impl FnMut(), mut sync: impl FnMut(&File) -> io::Result<()>) -> io::Result<usize> {
        let dir = match LogDir::open(self.dir()) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            result => result?,
        };
        let purge = dir.purge_lock()?;
        let mut stage = purge.stage()?;
        let (mut source, snapshot) = {
            let _writer = dir.writer()?;
            let file = match dir.read() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
                result => result?,
            };
            let size = file.metadata()?.len();
            (file, size)
        };
        let mut reader = BufReader::new(Read::by_ref(&mut source).take(snapshot));
        let mut dropped = 0usize;
        {
            let mut out = io::BufWriter::new(&stage.file);
            let mut line = Vec::new();
            loop {
                line.clear();
                let count = Read::by_ref(&mut reader).take(MAX_LINE as u64 + 1).read_until(b'\n', &mut line)?;
                if count == 0 { break; }
                if count > MAX_LINE && !line.ends_with(b"\n") {
                    reader.skip_until(b'\n')?;
                }
                if count <= MAX_LINE && line.ends_with(b"\n") && Record::retained(&line, now).is_some() {
                    out.write_all(&line)?;
                } else {
                    dropped = dropped.saturating_add(1);
                }
            }
            out.flush()?;
        }
        if dropped == 0 { return Ok(0); }
        between();
        let mut position = snapshot;
        for _ in 0..TAIL_ROUNDS {
            let end = source.metadata()?.len();
            copy_tail(&mut source, &mut stage.file, position, end)?;
            position = end;
            sync(&stage.file)?;
            between();
            let _writer = dir.writer()?;
            let end = source.metadata()?.len();
            let tail = end.checked_sub(position).ok_or_else(|| io::Error::other("log truncated"))?;
            if tail > LOCKED_TAIL_MAX { continue; }
            copy_tail(&mut source, &mut stage.file, position, end)?;
            self.locked_tail.store(tail, Ordering::Relaxed);
            // These last bytes have the same durability as ordinary appends. Sync the open
            // descriptor after releasing the writer, including when a new message arrives.
            stage.publish(&source)?;
            drop(_writer);
            sync(&stage.file)?;
            return Ok(dropped);
        }
        Err(io::Error::new(io::ErrorKind::WouldBlock, "busy message log"))
    }

    /// Runs [`Log::purge`] on a thread of its own, so the message loop never waits for it. Returns
    /// `None` when a purge is already running (the next tick tries again) or no thread could be
    /// made; a failed purge is reported once without content.
    pub fn purge_in_background(self: &std::sync::Arc<Self>, now: u64) -> Option<std::thread::JoinHandle<()>> {
        if now < self.next_purge.load(Ordering::Acquire) || self.purging.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return None;
        }
        let log = std::sync::Arc::clone(self);
        let spawned = std::thread::Builder::new().name("msglog-purge".into()).spawn(move || {
            let delay = if log.purge(now).is_err() {
                eprintln!("ragon chat: the message log could not be purged; expired records stay hidden");
                60
            } else { PURGE_EVERY_SECS };
            log.next_purge.store(now.saturating_add(delay), Ordering::Release);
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

fn copy_tail(source: &mut File, out: &mut File, from: u64, end: u64) -> io::Result<()> {
    let count = end.checked_sub(from).ok_or_else(|| io::Error::other("log truncated"))?;
    source.seek(SeekFrom::Start(from))?;
    if io::copy(&mut source.take(count), out)? != count {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "log truncated"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;


    /// A private scratch folder the test owns: created exclusively under a random name, removed on drop.
    struct Scratch(tempfile::TempDir);

    impl std::ops::Deref for Scratch {
        type Target = Path;
        fn deref(&self) -> &Path {
            self.0.path()
        }
    }

    impl AsRef<Path> for Scratch {
        fn as_ref(&self) -> &Path {
            self.0.path()
        }
    }

    fn dir(name: &str) -> Scratch {
        let dir = Scratch(tempfile::Builder::new().prefix(&format!("ragon-msglog-{name}-")).tempdir().unwrap());
        crate::store::private_dir(&dir).unwrap();
        dir
    }

    fn writer_free(dir: &Path) -> bool {
        File::options().write(true).open(dir.join("message-log.writer.lock")).unwrap().try_lock().is_ok()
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
        let broken = Log { path: blocker.join("log"), next_purge: Default::default(), failures: Default::default(), purging: Default::default(), locked_tail: Default::default() };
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
                assert!(writer_free(&d), "the append lock is not held during the copy");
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
                assert!(writer_free(&d), "the append lock is not held in a purge's unlocked phases");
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
    fn kw6_a_sustained_tail_at_finalization_defers_without_losing_an_append() {
        let d = dir("sustained");
        let log = Log::open(&d);
        let other_writer = Log::open(&d);
        assert!(log.record(1, Direction::In, "wechat:u", "u", "expired"));
        let now = KEEP_SECS + 2;
        let mut writes = 0;
        let result = log.purge_with(now, || {
            for _ in 0..10 {
                assert!(other_writer.record(now, Direction::In, "wechat:u", "u", &"x".repeat(TEXT_MAX)));
                writes += 1;
            }
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(log.locked_tail.load(Ordering::Relaxed), 0);
        let before = std::fs::read_to_string(Log::path(&d)).unwrap();
        assert_eq!(before.lines().count(), writes + 1);
        assert!(before.contains("expired"));
        assert_eq!(log.purge(now).unwrap(), 1);
        let after = std::fs::read_to_string(Log::path(&d)).unwrap();
        assert_eq!(after, before.split_once('\n').unwrap().1);
    }

    #[test]
    fn kw6_an_independent_writer_can_append_during_every_disk_sync() {
        let d = dir("sync");
        let log = Log::open(&d);
        assert!(log.record(1, Direction::In, "wechat:u", "u", "expired"));
        let now = KEEP_SECS + 2;
        let mut syncs = 0;
        log.purge_with_sync(now, || {}, |file| {
            assert!(writer_free(&d), "writer held during disk sync");
            assert!(Log::open(&d).record(now, Direction::In, "wechat:u", "u", "during sync"));
            syncs += 1;
            file.sync_all()
        }).unwrap();
        assert_eq!(syncs, 2);
        let kept = std::fs::read_to_string(Log::path(&d)).unwrap();
        assert_eq!(kept.lines().count(), 2);
        assert!(!kept.contains("expired"));
    }

    #[test]
    fn kw6_oversized_identifiers_are_refused_without_writing() {
        let d = dir("ids");
        let log = Log::open(&d);
        let huge = "x".repeat(1025);
        for (chat, sender) in [("wechat:u", huge.as_str()), (huge.as_str(), "u")] {
            assert!(!log.record(1, Direction::In, chat, sender, "ignored"));
        }
        assert!(!Log::path(&d).exists());
        assert_eq!(log.failures(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn kw6_links_never_redirect_the_writer_reader_or_purge() {
        use std::os::unix::fs::symlink;
        let d = dir("links");
        let target = dir("target");
        let target_log = Log::open(&target);
        assert!(target_log.record(1, Direction::In, "wechat:u", "u", "private"));
        let sentinel = std::fs::read(Log::path(&target)).unwrap();
        symlink(Log::path(&target), Log::path(&d)).unwrap();
        symlink(&target, d.join("linked-dir")).unwrap();
        for path in [d.to_path_buf(), d.join("linked-dir")] {
            let log = Log::open(&path);
            assert!(!log.record(1, Direction::In, "wechat:u", "u", "refused"));
            assert!(message_log::page(&path, 1, 0, 10).is_err());
            assert!(log.purge(KEEP_SECS + 2).is_err());
            assert_eq!(std::fs::read(Log::path(&target)).unwrap(), sentinel);
        }
    }

    #[cfg(unix)]
    #[test]
    fn kw6_unsafe_files_and_writable_directories_are_refused() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("unsafe");
        let log = Log::open(&d);
        assert!(log.record(1, Direction::In, "wechat:u", "u", "original"));
        let path = Log::path(&d);
        let before = std::fs::read(&path).unwrap();
        for case in ["hard-link", "file-mode", "directory-mode"] {
            match case {
                "hard-link" => std::fs::hard_link(&path, d.join("alias")).unwrap(),
                "file-mode" => std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap(),
                _ => std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o777)).unwrap(),
            }
            assert!(!log.record(2, Direction::In, "wechat:u", "u", "refused"));
            assert!(message_log::page(&d, 2, 0, 10).is_err());
            assert!(log.purge(KEEP_SECS + 2).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), before);
            if case == "hard-link" { std::fs::remove_file(d.join("alias")).unwrap(); }
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
    }

    #[test]
    fn kw6_a_failed_background_purge_retries_before_the_next_daily_run() {
        let d = dir("retry");
        let log = std::sync::Arc::new(Log::open(&d));
        assert!(log.record(1, Direction::In, "wechat:u", "u", "expired"));
        let now = KEEP_SECS + 2;
        let dir = LogDir::open(&d).unwrap();
        let other = dir.purge_lock().unwrap();
        log.purge_in_background(now).unwrap().join().unwrap();
        assert!(log.purge_in_background(now + 59).is_none());
        drop(other);
        log.purge_in_background(now + 60).unwrap().join().unwrap();
        assert!(std::fs::read(Log::path(&d)).unwrap().is_empty());
        assert!(log.purge_in_background(now + 120).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn kw6_rotation_preserves_a_replaced_destination() {
        let d = dir("replace");
        let log = Log::open(&d);
        assert!(log.record(1, Direction::In, "wechat:u", "u", "old"));
        let mut moved = false;
        let result = log.purge_with(KEEP_SECS + 2, || {
            if !moved {
                std::fs::rename(Log::path(&d), d.join("original")).unwrap();
                assert!(log.record(2, Direction::In, "wechat:u", "u", "replacement"));
                moved = true;
            }
        });
        assert!(result.is_err());
        assert!(std::fs::read_to_string(Log::path(&d)).unwrap().contains("replacement"));
    }

    #[test]
    fn kw6_a_purge_with_nothing_expired_leaves_the_log_and_takes_no_lock() {
        let d = dir("nothing");
        let log = Log::open(&d);
        log.record(100, Direction::In, "wechat:u", "u", "fresh");
        let before = std::fs::read(Log::path(&d)).unwrap();
        assert_eq!(log.purge_with(200, || assert!(writer_free(&d))).unwrap(), 0);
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
            log.purge_with(now, || {
                let stage = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.path())
                    .find(|p| p.extension().is_some_and(|ext| ext == "purge")).unwrap();
                mode.set(stage.metadata().unwrap().permissions().mode() & 0o777);
            }).unwrap();
            assert_eq!(mode.get(), 0o600);
        }
        let d2 = dir("temp-fail");
        let log2 = Log::open(&d2);
        log2.record(1, Direction::In, "wechat:a", "a", "old");
        log2.record(now, Direction::In, "wechat:a", "a", "new");
        let dir = LogDir::open(&d2).unwrap();
        let _first_purge = dir.purge_lock().unwrap();
        assert!(log2.purge(now).is_err());
        let text = std::fs::read_to_string(Log::path(&d2)).unwrap();
        assert!(text.contains("old") && text.contains("new"));
    }

    #[cfg(unix)]
    #[test]
    fn kw6_an_interrupted_purge_is_recovered_but_a_staging_link_is_refused() {
        use std::os::unix::fs::{OpenOptionsExt, symlink};
        let d = dir("interrupted");
        let log = Log::open(&d);
        assert!(log.record(1, Direction::In, "wechat:u", "u", "expired"));
        let stage = d.join("message-log.jsonl.purge");
        let target = d.join("elsewhere");
        std::fs::write(&target, b"sentinel").unwrap();
        symlink(&target, &stage).unwrap();
        assert!(log.purge(KEEP_SECS + 2).is_err());
        assert!(stage.is_symlink());
        assert_eq!(std::fs::read(&target).unwrap(), b"sentinel");
        std::fs::remove_file(&stage).unwrap();
        File::options().create_new(true).write(true).mode(0o600).open(&stage).unwrap().write_all(b"old staging data").unwrap();
        assert_eq!(log.purge(KEEP_SECS + 2).unwrap(), 1);
        assert!(!stage.exists());
        assert!(std::fs::read(Log::path(&d)).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn kw6_a_replaced_staging_entry_is_neither_published_nor_removed() {
        let d = dir("replace-stage");
        let log = Log::open(&d);
        assert!(log.record(1, Direction::In, "wechat:u", "u", "expired"));
        let original = std::fs::read(Log::path(&d)).unwrap();
        let stage = d.join("message-log.jsonl.purge");
        let mut replaced = false;
        let result = log.purge_with(KEEP_SECS + 2, || {
            if !replaced {
                std::fs::rename(&stage, d.join("moved")).unwrap();
                std::fs::write(&stage, b"replacement").unwrap();
                replaced = true;
            }
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(Log::path(&d)).unwrap(), original);
        assert_eq!(std::fs::read(stage).unwrap(), b"replacement");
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
