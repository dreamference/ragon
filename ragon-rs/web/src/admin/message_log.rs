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

use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::Path;

use serde_json::{Value, json};

/// How long a record is kept (KW-6); the same number as the writer's `msglog::KEEP_SECS`.
pub const KEEP_SECS: u64 = 30 * 24 * 3600;
pub const DEFAULT_PAGE: usize = 100;
pub const MAX_PAGE: usize = 200;
/// The longest line read; a longer one is skipped (the writer cuts a text at 8000 characters).
const LINE_CAP: usize = 256 * 1024;

/// The log file of a chat directory.
pub fn path(chat_dir: &Path) -> std::path::PathBuf {
    chat_dir.join("message-log.jsonl")
}

/// One page: `{ "records": [...], "next": <offset or null>, "keepDays": 30 }`.
pub fn page(chat_dir: &Path, now: u64, after: u64, limit: usize) -> std::io::Result<Value> {
    let limit = limit.clamp(1, MAX_PAGE);
    let file = match std::fs::File::open(path(chat_dir)) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(json!({ "records": [], "next": null, "keepDays": 30 })),
        Err(err) => return Err(err),
    };
    let length = file.metadata()?.len();
    let mut reader = BufReader::new(file);
    let mut offset = after.min(length);
    reader.seek(SeekFrom::Start(offset))?;
    // A cursor inside a line (the file was rewritten): skip to the next line start.
    if offset > 0 {
        reader.seek(SeekFrom::Start(offset - 1))?;
        let mut previous = [0u8; 1];
        std::io::Read::read_exact(&mut reader, &mut previous)?;
        if previous[0] != b'\n' {
            let mut skipped = Vec::new();
            let read = reader.read_line_capped(&mut skipped)?;
            offset += read as u64;
        }
    }
    let mut records = Vec::new();
    let mut line = Vec::new();
    let mut next = None;
    loop {
        line.clear();
        let read = reader.read_line_capped(&mut line)?;
        if read == 0 {
            break;
        }
        if line.last() != Some(&b'\n') {
            // A write in flight: not a record yet.
            break;
        }
        offset += read as u64;
        if records.len() == limit {
            next = Some(offset - read as u64);
            break;
        }
        if line.len() > LINE_CAP {
            continue;
        }
        let Ok(value) = serde_json::from_slice::<Value>(&line) else { continue };
        let Some(time) = value.get("t").and_then(Value::as_u64) else { continue };
        if now.saturating_sub(time) > KEEP_SECS {
            continue;
        }
        let field = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
        let (Some(direction), Some(chat), Some(sender), Some(text)) = (field("dir"), field("chat"), field("sender"), field("text")) else { continue };
        records.push(json!({ "time": time, "direction": direction, "chat": chat, "sender": sender, "text": text }));
    }
    Ok(json!({ "records": records, "next": next, "keepDays": 30 }))
}

/// Reads up to a newline, keeping at most one `LINE_CAP` + 1 of it in memory.
trait TakeUntil {
    fn read_line_capped(&mut self, into: &mut Vec<u8>) -> std::io::Result<usize>;
}

impl<R: BufRead> TakeUntil for R {
    fn read_line_capped(&mut self, into: &mut Vec<u8>) -> std::io::Result<usize> {
        let mut total = 0;
        loop {
            let (done, used) = {
                let available = self.fill_buf()?;
                if available.is_empty() {
                    return Ok(total);
                }
                match available.iter().position(|byte| *byte == b'\n') {
                    Some(at) => {
                        if into.len() <= LINE_CAP {
                            into.extend_from_slice(&available[..=at]);
                        } else {
                            into.push(b'\n');
                        }
                        (true, at + 1)
                    }
                    None => {
                        if into.len() <= LINE_CAP {
                            into.extend_from_slice(available);
                        }
                        (false, available.len())
                    }
                }
            };
            self.consume(used);
            total += used;
            if done {
                return Ok(total);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-msglog-page-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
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
        std::fs::write(path(&d), body).unwrap();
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
        std::fs::write(path(&d), &body).unwrap();
        let got = page(&d, now, 0, 10).unwrap();
        assert_eq!(got["records"].as_array().unwrap().len(), 1);
        // A cursor in the middle of the first line skips to the next line start.
        let got = page(&d, now, 5, 10).unwrap();
        assert!(got["records"].as_array().unwrap().is_empty());
        // No file: an empty page, not an error.
        assert!(page(&dir("none"), now, 0, 10).unwrap()["records"].as_array().unwrap().is_empty());
    }

    #[test]
    fn a_huge_line_is_skipped_without_being_held() {
        let d = dir("huge");
        let now = 1_000_000;
        let mut body = line(now, &"x".repeat(LINE_CAP * 2));
        body.push_str(&line(now, "after"));
        std::fs::write(path(&d), body).unwrap();
        let got = page(&d, now, 0, 10).unwrap();
        let records = got["records"].as_array().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["text"], "after");
    }
}
