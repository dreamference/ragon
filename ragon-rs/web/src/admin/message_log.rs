//! `GET /api/admin/messageLog`: the 30-day message log of the messenger bridges (KAKAO_WECHAT KW-6)
//! for the primary's admins. The route sits behind `admit`, so an anonymous caller, a user, a key and
//! a tool get the 404 of any unknown path before this code runs.
//!
//! The log is `chat/message-log.jsonl` (the bridge process appends, one JSON line per record). A page
//! is read by byte offset: `after` is where to start (the `next` of the page before; 0 the first),
//! `limit` the most records (1..=MAX_PAGE, default DEFAULT_PAGE). The file is streamed line by line,
//! never loaded whole, and a record older than 30 days is never returned, whether or not the daily
//! purge ran. A last line without its newline is a write in flight and is left for the next page.
//! The purge rewrites the file; an `after` that is no longer a line start only skips to the next
//! one, so a stale cursor never returns a half record.

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use crate::message_log_files::{LogDir, MAX_LINE};
use serde_json::{Value, json};

/// How long a record is kept (KW-6); the same number as the writer's `msglog::KEEP_SECS`.
pub const KEEP_SECS: u64 = 30 * 24 * 3600;
pub const DEFAULT_PAGE: usize = 100;
pub const MAX_PAGE: usize = 200;
/// Maximum file bytes scanned for one page, including expired and malformed lines.
const SCAN_BYTES: u64 = 2 * 1024 * 1024;

/// The bridge writes short field names on disk. The page uses the public field names.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct Record {
    #[serde(rename(deserialize = "t"))]
    pub time: u64,
    #[serde(rename(deserialize = "dir"))]
    pub direction: String,
    pub chat: String,
    pub sender: String,
    pub text: String,
}

pub const ID_BYTES: usize = 1024;
pub const TEXT_CHARS: usize = 8_000;

impl Record {
    pub fn retained(line: &[u8], now: u64) -> Option<Self> {
        let row: Self = serde_json::from_slice(line).ok()?;
        (now.saturating_sub(row.time) <= KEEP_SECS && row.time <= 8_640_000_000_000
            && matches!(row.direction.as_str(), "in" | "out")
            && row.chat.len() <= ID_BYTES && row.sender.len() <= ID_BYTES
            && row.text.chars().count() <= TEXT_CHARS).then_some(row)
    }
}

/// The log file of a chat directory.
pub fn path(chat_dir: &Path) -> std::path::PathBuf {
    chat_dir.join(crate::message_log_files::NAME)
}

/// One page: `{ "records": [...], "next": <offset or null>, "keepDays": 30 }`.
pub fn page(chat_dir: &Path, now: u64, after: u64, limit: usize) -> std::io::Result<Value> {
    let (records, next) = records(chat_dir, now, after, limit)?;
    Ok(json!({ "records": records, "next": next, "keepDays": 30 }))
}

pub fn records(chat_dir: &Path, now: u64, after: u64, limit: usize) -> std::io::Result<(Vec<Record>, Option<u64>)> {
    let limit = limit.clamp(1, MAX_PAGE);
    let file = match LogDir::open(chat_dir).and_then(|dir| dir.read()) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), None)),
        Err(err) => return Err(err),
    };
    let length = file.metadata()?.len();
    let mut offset = after.min(length);
    let mut reader = BufReader::new(file);
    reader.seek(SeekFrom::Start(offset.saturating_sub(1)))?;
    if offset > 0 {
        let mut previous = [0];
        reader.read_exact(&mut previous)?;
        if previous[0] != b'\n' {
            let count = bounded_line(&mut reader, length - offset, &mut Vec::new())?;
            offset += count as u64;
        }
    }
    let start = offset;
    let mut records = Vec::new();
    let mut line = Vec::new();
    let mut next = None;
    while offset < length {
        if records.len() == limit || offset - start >= SCAN_BYTES - MAX_LINE as u64 {
            next = Some(offset);
            break;
        }
        let read = bounded_line(&mut reader, length - offset, &mut line)?;
        if read == 0 || !line.ends_with(b"\n") {
            break;
        }
        offset += read as u64;
        if let Some(record) = Record::retained(&line, now) {
            records.push(record);
        }
    }
    Ok((records, next))
}

/// A malformed oversized line refuses the entire page, even without a newline.
fn bounded_line(reader: &mut impl BufRead, remaining: u64, line: &mut Vec<u8>) -> std::io::Result<usize> {
    line.clear();
    let read = reader.take(remaining.min(MAX_LINE as u64 + 1)).read_until(b'\n', line)?;
    if read > MAX_LINE {
        return Err(std::io::Error::other("oversized message log record"));
    }
    Ok(read)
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
        let dir = Scratch(tempfile::Builder::new().prefix(&format!("ragon-msglog-page-{name}-")).tempdir().unwrap());
        crate::auth::private_dir(&dir).unwrap();
        dir
    }

    fn write_log(dir: &Path, bytes: impl AsRef<[u8]>) {
        use std::io::Write;
        let mut file = LogDir::open(dir).unwrap().append().unwrap();
        file.set_len(0).unwrap();
        file.write_all(bytes.as_ref()).unwrap();
    }

    fn line(time: u64, text: &str) -> String {
        format!("{}\n", json!({ "t": time, "dir": "in", "chat": "wechat:u", "sender": "u", "text": text }))
    }

    #[test]
    fn pages_follow_the_cursor_and_hide_what_is_past_30_days() {
        let d = dir("pages");
        let now = 100 * 24 * 3600;
        let mut body = line(1, "expired");
        for n in 0..5 {
            body.push_str(&line(now - 100 + n, &format!("m{n}")));
        }
        body.push_str("not json\n");
        write_log(&d, body);
        let first = page(&d, now, 0, 2).unwrap();
        let texts = |page: &Value| page["records"].as_array().unwrap().iter().map(|r| r["text"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(texts(&first), ["m0", "m1"]);
        let second = page(&d, now, first["next"].as_u64().unwrap(), 2).unwrap();
        assert_eq!(texts(&second), ["m2", "m3"]);
        let third = page(&d, now, second["next"].as_u64().unwrap(), 2).unwrap();
        assert_eq!(texts(&third), ["m4"]);
        assert!(third["next"].is_null());
    }

    #[test]
    fn a_write_in_flight_and_a_cursor_inside_a_line_return_no_half_record() {
        let d = dir("half");
        let now = 1_000_000;
        let mut body = line(now, "whole");
        body.push_str("{\"t\":1000000,\"dir\":\"in\",\"chat\":\"wechat:u\",\"se");
        write_log(&d, &body);
        let got = page(&d, now, 0, 10).unwrap();
        assert_eq!(got["records"].as_array().unwrap().len(), 1);
        // A cursor in the middle of the first line skips to the next line start.
        let got = page(&d, now, 5, 10).unwrap();
        assert!(got["records"].as_array().unwrap().is_empty());
        // No file: an empty page, not an error.
        assert!(page(&dir("none"), now, 0, 10).unwrap()["records"].as_array().unwrap().is_empty());
    }

    #[test]
    fn oversized_lines_refuse_the_whole_page_even_without_a_newline() {
        let d = dir("huge");
        let body = line(100, "first") + &"x".repeat(MAX_LINE + 5);
        for ending in ["", "\n"] {
            write_log(&d, body.clone() + ending);
            assert!(page(&d, 100, 0, 10).is_err());
            assert!(page(&d, 100, line(100, "first").len() as u64 + 1, 10).is_err());
        }
    }

    #[test]
    fn expired_records_cannot_force_an_unbounded_scan() {
        let d = dir("scan");
        let old = line(1, &"x".repeat(4096));
        let body = old.repeat(SCAN_BYTES as usize / old.len() + 1) + &line(KEEP_SECS + 2, "fresh");
        write_log(&d, body);
        let first = page(&d, KEEP_SECS + 2, 0, 10).unwrap();
        assert_eq!(first["records"], json!([]));
        let next = first["next"].as_u64().unwrap();
        assert!(next <= SCAN_BYTES);
        assert_eq!(page(&d, KEEP_SECS + 2, next, 10).unwrap()["records"][0]["text"], "fresh");
    }
}
