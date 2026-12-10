//! The Admin page's message log (spec KAKAO_WECHAT KW-6): the 30-day record the chat bridge keeps of
//! each message a logged messenger carries, shown to admins only.
//!
//! The file is `<codex home>/chat/message-log.jsonl`, one JSON line per record, written by the chat
//! bridge (`ragon-chat`'s `msglog`; a test there checks both sides read the same format). This side
//! only reads. The caller reaches [`list`] only through `admit` (a signed-in admin of the primary;
//! a user, a key, a service account, a bridge and an unauthenticated caller get the 404 before
//! anything is read), and the route is read-only. A record older than 30 days is never returned,
//! whatever the file still holds.

use std::collections::VecDeque;
use std::io::BufRead;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// How long a record is shown (the bridge purges at the same age).
pub const KEEP_SECS: u64 = 30 * 24 * 3600;
/// The most records one answer carries (the newest); `truncated` says when there were more.
pub const MAX_RECORDS: usize = 2_000;
/// The most bytes one encoded record may take; a longer line is discarded as it is read, never held.
pub const MAX_LINE_BYTES: usize = 64 * 1024;

/// Reads one line into `buf` (without the newline), holding at most [`MAX_LINE_BYTES`]: past that the
/// rest of the line is consumed and dropped. Returns None at the end of the file, Some(false) for an
/// oversized line (skip it), Some(true) for a line in `buf`.
fn read_bounded_line<R: BufRead>(reader: &mut R, buf: &mut Vec<u8>) -> std::io::Result<Option<bool>> {
    buf.clear();
    let mut seen = false;
    let mut oversized = false;
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            return Ok(if seen { Some(!oversized) } else { None });
        }
        seen = true;
        let (take, done) = match chunk.iter().position(|&b| b == b'\n') {
            Some(i) => (i, true),
            None => (chunk.len(), false),
        };
        if !oversized {
            if buf.len() + take > MAX_LINE_BYTES {
                oversized = true;
                buf.clear();
            } else {
                buf.extend_from_slice(&chunk[..take]);
            }
        }
        reader.consume(take + usize::from(done));
        if done {
            return Ok(Some(!oversized));
        }
    }
}

/// The log file under a node's `~/.ragon`.
pub fn path(codex_home: &Path) -> PathBuf {
    codex_home.join("chat").join("message-log.jsonl")
}

fn expired(time: u64, now: u64) -> bool {
    now.saturating_sub(time) > KEEP_SECS
}

/// The answer's body: the records of the last 30 days, oldest first, at most [`MAX_RECORDS`].
/// A line that is not a record is skipped; a missing file is an empty log (`enabled: false`). Any
/// other read error is returned, never shown as a disabled log. The file is read line by line into a
/// buffer of at most [`MAX_RECORDS`] records, so a large log is never held whole.
pub fn list(codex_home: &Path, now: u64) -> std::io::Result<Value> {
    let file = match std::fs::File::open(path(codex_home)) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(json!({ "enabled": false, "keep_days": 30, "messages": [], "truncated": false }));
        }
        Err(error) => return Err(error),
    };
    let mut records: VecDeque<Value> = VecDeque::new();
    let mut truncated = false;
    let mut reader = std::io::BufReader::new(file);
    let mut line = Vec::new();
    while let Some(fits) = read_bounded_line(&mut reader, &mut line)? {
        if !fits {
            continue;
        }
        let Some(record) = std::str::from_utf8(&line).ok().and_then(parse) else { continue };
        if expired(record["time"].as_u64().unwrap_or(0), now) {
            continue;
        }
        if records.len() == MAX_RECORDS {
            records.pop_front();
            truncated = true;
        }
        records.push_back(record);
    }
    Ok(json!({ "enabled": true, "keep_days": 30, "messages": records, "truncated": truncated }))
}

fn parse(line: &str) -> Option<Value> {
    let value: Value = serde_json::from_str(line).ok()?;
    let field = |name: &str| value.get(name).and_then(Value::as_str).map(str::to_string);
    Some(json!({
        "time": value.get("t").and_then(Value::as_u64)?,
        "direction": field("dir")?,
        "chat": field("chat")?,
        "sender": field("sender")?,
        "text": field("text")?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh directory this test alone owns: created exclusively (never an existing path), removed
    /// on drop with only its own tree.
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static N: AtomicU64 = AtomicU64::new(0);
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            loop {
                let candidate = std::env::temp_dir().join(format!("ragon-admin-messages-{nanos}-{}", N.fetch_add(1, Ordering::Relaxed)));
                match std::fs::create_dir(&candidate) {
                    Ok(()) => return Self(candidate),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("fixture dir: {e}"),
                }
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_record_past_30_days_is_not_listed_and_a_missing_file_is_an_empty_log() {
        let fixture = Fixture::new();
        let dir = fixture.0.clone();
        assert_eq!(list(&dir, 10).unwrap()["enabled"], false);
        std::fs::create_dir_all(dir.join("chat")).unwrap();
        let now = 100 * 24 * 3600;
        let old = now - KEEP_SECS - 1;
        let edge = now - KEEP_SECS;
        let lines = [
            json!({ "t": old, "dir": "in", "chat": "kakao:a", "sender": "a", "text": "old" }),
            json!({ "t": edge, "dir": "out", "chat": "kakao:a", "sender": "ragon", "text": "edge" }),
            json!({ "t": now, "dir": "in", "chat": "wechat:b", "sender": "b", "text": "new" }),
        ];
        let mut body = lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
        body.push_str("\nnot json\n{\"t\":1}\n");
        std::fs::write(path(&dir), body).unwrap();
        let answer = list(&dir, now).unwrap();
        let texts: Vec<&str> = answer["messages"].as_array().unwrap().iter().filter_map(|m| m["text"].as_str()).collect();
        assert_eq!(texts, ["edge", "new"], "day 30 stays, day 30 + 1 s goes, a broken line is skipped");
        assert_eq!(answer["messages"][1]["chat"], "wechat:b");
    }

    #[test]
    fn only_the_newest_records_come_back_and_the_answer_says_so() {
        let fixture = Fixture::new();
        let dir = fixture.0.clone();
        std::fs::create_dir_all(dir.join("chat")).unwrap();
        let body: String = (0..MAX_RECORDS + 3).map(|n| format!("{}\n", json!({ "t": 1000 + n, "dir": "in", "chat": "kakao:a", "sender": "a", "text": n.to_string() }))).collect();
        std::fs::write(path(&dir), body).unwrap();
        let answer = list(&dir, 2000).unwrap();
        assert_eq!(answer["truncated"], true);
        assert_eq!(answer["messages"].as_array().unwrap().len(), MAX_RECORDS);
        assert_eq!(answer["messages"][0]["text"], "3");
    }

    #[test]
    fn a_read_error_other_than_a_missing_file_is_an_error_not_a_disabled_log() {
        let fixture = Fixture::new();
        let dir = fixture.0.clone();
        // a directory where the log file should be: opening works, reading fails (or opening does)
        std::fs::create_dir_all(path(&dir)).unwrap();
        assert!(list(&dir, 10).is_err());
    }

    #[test]
    fn a_log_far_over_the_cap_keeps_only_the_newest_in_order() {
        let fixture = Fixture::new();
        let dir = fixture.0.clone();
        std::fs::create_dir_all(dir.join("chat")).unwrap();
        let total = MAX_RECORDS * 5;
        let mut body: Vec<u8> = (0..total).flat_map(|n| format!("{}\n", json!({ "t": 1000 + n, "dir": "in", "chat": "kakao:a", "sender": "a", "text": n.to_string() })).into_bytes()).collect();
        body.extend_from_slice(b"\xff\xfe not utf-8\n");
        std::fs::write(path(&dir), body).unwrap();
        let answer = list(&dir, 2000).unwrap();
        let messages = answer["messages"].as_array().unwrap();
        assert_eq!(messages.len(), MAX_RECORDS);
        assert_eq!(answer["truncated"], true);
        assert_eq!(messages[0]["text"], (total - MAX_RECORDS).to_string());
        assert_eq!(messages[MAX_RECORDS - 1]["text"], (total - 1).to_string());
    }

    #[test]
    fn an_oversized_line_is_dropped_without_being_held_and_the_next_line_survives() {
        let fixture = Fixture::new();
        let dir = fixture.0.clone();
        std::fs::create_dir_all(dir.join("chat")).unwrap();
        let mut body = vec![b'x'; MAX_LINE_BYTES * 4];
        body.push(b'\n');
        body.extend_from_slice(json!({ "t": 1500, "dir": "in", "chat": "kakao:a", "sender": "a", "text": "after" }).to_string().as_bytes());
        body.push(b'\n');
        // a final oversized line with no newline at all
        body.extend(std::iter::repeat(b'y').take(MAX_LINE_BYTES * 2));
        std::fs::write(path(&dir), body).unwrap();
        let answer = list(&dir, 2000).unwrap();
        let texts: Vec<&str> = answer["messages"].as_array().unwrap().iter().filter_map(|m| m["text"].as_str()).collect();
        assert_eq!(texts, ["after"]);
        let mut buf = Vec::new();
        let mut reader = std::io::BufReader::with_capacity(16, &b"zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"[..]);
        assert_eq!(read_bounded_line(&mut reader, &mut buf).unwrap(), Some(true));
        assert_eq!(read_bounded_line(&mut reader, &mut buf).unwrap(), None);
    }

    #[test]
    fn a_valid_oversized_message_is_dropped_bounded_and_the_next_valid_one_is_listed() {
        let fixture = Fixture::new();
        let dir = fixture.0.clone();
        std::fs::create_dir_all(dir.join("chat")).unwrap();
        let big = json!({ "t": 1400, "dir": "in", "chat": "kakao:a", "sender": "a", "text": "b".repeat(MAX_LINE_BYTES * 3) }).to_string();
        assert!(big.len() > MAX_LINE_BYTES && serde_json::from_str::<Value>(&big).is_ok());
        let short = json!({ "t": 1500, "dir": "in", "chat": "kakao:a", "sender": "a", "text": "after" }).to_string();
        let body = format!("{big}\n{short}\n");
        std::fs::write(path(&dir), body.as_bytes()).unwrap();
        let answer = list(&dir, 2000).unwrap();
        let texts: Vec<&str> = answer["messages"].as_array().unwrap().iter().filter_map(|m| m["text"].as_str()).collect();
        assert_eq!(texts, ["after"]);
        // the helper itself: the valid oversized line comes back as skipped, with nothing retained,
        // then the short line is read whole
        let mut buf = Vec::new();
        let mut reader = std::io::BufReader::with_capacity(4096, body.as_bytes());
        assert_eq!(read_bounded_line(&mut reader, &mut buf).unwrap(), Some(false));
        assert!(buf.is_empty());
        assert!(buf.capacity() <= 2 * MAX_LINE_BYTES, "retained buffer {} is not bounded", buf.capacity());
        assert_eq!(read_bounded_line(&mut reader, &mut buf).unwrap(), Some(true));
        assert_eq!(buf, short.as_bytes());
    }
}
