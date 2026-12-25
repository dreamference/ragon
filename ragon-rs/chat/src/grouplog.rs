//! Records and limits for groups (MESSENGER_GROUPS GR-11, GR-12, GR-14, GR-15).
//!
//! `group-log.jsonl` holds each tagged message and its answer for 30 days with the sender's id and
//! role; the hub removes the aged lines once a day. Refusals are lines in `group-admin.log`, beside
//! the owner's changes. `ragon chat <messenger> group history <group>` and `group log <group>` read
//! them back. A stranger's lines are counted, so a flood cannot grow either file. Every function
//! takes the time as an argument, so a test moves the clock.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::fs::File;
use std::fs::OpenOptions;
use std::io;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::io::Write;
use std::path::Path;

use serde_json::Value;
use serde_json::json;

/// A stranger's tagged messages counted per user per hour (owner answer Q120).
pub const USER_PER_HOUR: usize = 10;
/// Strangers' tagged messages counted per group per hour.
pub const GROUP_PER_HOUR: usize = 60;
const HOUR: u64 = 3600;
/// Users and groups the limiter remembers at once.
const KEYS: usize = 4096;
/// Characters of one tagged message that reach the model (GR-12).
pub const MODEL_CHARS: usize = 8000;
/// Characters of an answer the history keeps.
const ANSWER_CHARS: usize = 16_000;
/// How long the history keeps a line (KW-6, owner answer Q60).
pub const RETENTION_SECS: u64 = 30 * 24 * HOUR;
const PURGE_EVERY_SECS: u64 = 24 * HOUR;
/// How many records `group history` and `group log` show when no number is given, and at most.
pub const SHOWN: usize = 50;
pub const SHOWN_MAX: usize = 1000;

const RECORD_BYTES: usize = 256 * 1024;
const MESSAGE_LOG: &str = "group-log.jsonl";
const ADMIN_LOG: &str = "group-admin.log";

/// What the limiter says about one stranger's message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admit {
    Yes,
    /// Over a limit; `first` is true once an hour per group.
    No { first: bool },
}

/// Strangers' messages of the last hour, per user and per group.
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
    /// Counts one message of `sender` in `chat` at `now`; a refused one is not counted.
    pub fn admit(&mut self, chat: &str, sender: &str, now: u64) -> Admit {
        let user = format!("{}\u{1f}{sender}", crate::hub::adapter_of(chat));
        if (!self.users.contains_key(&user) && self.users.len() >= KEYS) || (!self.groups.contains_key(chat) && self.groups.len() >= KEYS) {
            return Admit::No { first: false };
        }
        let users = self.users.entry(user).or_default();
        let groups = self.groups.entry(chat.to_string()).or_default();
        within(users, now);
        within(groups, now);
        if users.len() < USER_PER_HOUR && groups.len() < GROUP_PER_HOUR {
            users.push_back(now);
            groups.push_back(now);
            return Admit::Yes;
        }
        let first = self.told.get(chat).is_none_or(|at| now.saturating_sub(*at) >= HOUR);
        if first {
            self.told.insert(chat.to_string(), now);
        }
        Admit::No { first }
    }

    /// Drops what is an hour old, so idle users and groups cost nothing.
    pub fn sweep(&mut self, now: u64) {
        for windows in [&mut self.users, &mut self.groups] {
            windows.retain(|_, window| {
                within(window, now);
                !window.is_empty()
            });
        }
        self.told.retain(|_, at| now.saturating_sub(*at) < HOUR);
    }
}

/// A tagged message cut at 8,000 characters (GR-12).
pub fn cut_for_model(text: &str) -> String {
    text.chars().take(MODEL_CHARS).collect()
}

/// Which way a logged message went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    In,
    Out,
}

/// Adds one line under the store's lock. A line cut short by a crash is ended first, so it costs
/// only itself.
fn append(dir: &Path, name: &str, line: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(line)?;
    bytes.push(b'\n');
    crate::groups::Groups::locked(dir, |_| {
        let mut file = crate::groups::private_file(&dir.join(name), OpenOptions::new().create(true).read(true).append(true))?;
        if file.metadata()?.len() > 0 {
            file.seek(SeekFrom::End(-1))?;
            let mut last = [0];
            file.read_exact(&mut last)?;
            if last != [b'\n'] {
                bytes.insert(0, b'\n');
            }
        }
        file.write_all(&bytes)
    })
}

/// Records a tagged message or its answer (GR-14).
pub fn record(dir: &Path, now: u64, chat: &str, sender: &str, role: &str, way: Way, text: &str) {
    let text: String = text.chars().take(ANSWER_CHARS).collect();
    let way = if way == Way::In { "in" } else { "out" };
    if let Err(e) = append(dir, MESSAGE_LOG, &json!({ "at": now, "chat": chat, "sender": sender, "role": role, "way": way, "text": text })) {
        eprintln!("ragon chat: could not record a group message: {e}");
    }
}

/// Records that something was refused in a group, and to whom; never the message (GR-15).
pub fn refusal(dir: &Path, now: u64, chat: &str, sender: &str, kind: &str) {
    if let Err(e) = append(dir, ADMIN_LOG, &json!({ "at": now, "change": "refusal", "kind": kind, "chat": chat, "user": sender })) {
        eprintln!("ragon chat: could not record a group refusal: {e}");
    }
}

fn open_log(dir: &Path, name: &str) -> io::Result<Option<File>> {
    match crate::groups::private_file(&dir.join(name), OpenOptions::new().read(true)) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Calls `each` with every record and its line. A line that is no record, or is longer than any
/// this module writes, is passed over: one bad line must not hide the rest or keep them for ever.
fn each_record(file: File, mut each: impl FnMut(Value, &[u8]) -> io::Result<()>) -> io::Result<()> {
    let mut reader = BufReader::new(file);
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        if (&mut reader).take(RECORD_BYTES as u64).read_until(b'\n', &mut bytes)? == 0 {
            return Ok(());
        }
        if bytes.last() != Some(&b'\n') && bytes.len() >= RECORD_BYTES {
            reader.skip_until(b'\n')?;
            continue;
        }
        if let Ok(row) = serde_json::from_slice::<Value>(&bytes) {
            each(row, &bytes)?;
        }
    }
}

fn aged(row: &Value, now: u64) -> bool {
    row["at"].as_u64().is_none_or(|at| now.saturating_sub(at) > RETENTION_SECS)
}

fn newest(dir: &Path, name: &str, chat: &str, count: usize, keep: impl Fn(&Value) -> bool) -> io::Result<Vec<Value>> {
    let Some(file) = open_log(dir, name)? else { return Ok(Vec::new()) };
    let mut rows = VecDeque::new();
    each_record(file, |row, _| {
        if row["chat"].as_str() == Some(chat) && keep(&row) {
            rows.push_back(row);
            if rows.len() > count {
                rows.pop_front();
            }
        }
        Ok(())
    })?;
    Ok(rows.into())
}

/// The newest `count` messages and answers of a group, oldest first; nothing over 30 days old, even
/// when the bridge was off and has not removed it yet.
///
/// # Errors
/// The log exists and cannot be read.
pub fn history(dir: &Path, chat: &str, count: usize, now: u64) -> io::Result<Vec<Value>> {
    newest(dir, MESSAGE_LOG, chat, count, |row| !aged(row, now))
}

/// The newest `count` changes and refusals of a group, oldest first.
///
/// # Errors
/// The log exists and cannot be read.
pub fn admin_log(dir: &Path, chat: &str, count: usize) -> io::Result<Vec<Value>> {
    newest(dir, ADMIN_LOG, chat, count, |_| true)
}

/// Whether `c` cannot be seen and could move the cursor, turn the reading direction or hide text.
pub(crate) fn unseen(c: char) -> bool {
    c.is_control() || matches!(c, '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// Text from a chat for the owner's terminal: one line, with every character that could move the
/// cursor or turn the reading direction written out.
pub(crate) fn plain(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            let (raw, escaped) = if unseen(c) { (None, Some(c.escape_default())) } else { (Some(c), None) };
            raw.into_iter().chain(escaped.into_iter().flatten())
        })
        .collect()
}

/// A record as a line: `2026-12-07 12:00 UTC  in  member 42: hello` or `... member-add 42`.
pub fn line(row: &Value) -> String {
    let field = |name: &str| plain(row[name].as_str().unwrap_or_default());
    let at = crate::wechat_ilink::until_text(row["at"].as_u64().unwrap_or_default());
    match row["way"].as_str() {
        Some("in") => format!("{at}  {} {}: {}", field("role"), field("sender"), field("text")),
        Some(_) => format!("{at}  answer to {}: {}", field("sender"), field("text")),
        None => [at + " ", field("change"), field("kind"), field("user")].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" "),
    }
}

/// Removes the messages over 30 days old, and says how many lines went.
///
/// # Errors
/// The log cannot be read or replaced; it is then left as it was.
pub fn purge(dir: &Path, now: u64) -> io::Result<usize> {
    if open_log(dir, MESSAGE_LOG)?.is_none() {
        return Ok(0);
    }
    crate::groups::Groups::locked(dir, |_| {
        let Some(source) = open_log(dir, MESSAGE_LOG)? else { return Ok(0) };
        let tmp = dir.join(format!(".group-log.{}.tmp", ragon_web_server::auth::random_hex(16)));
        let mut out = io::BufWriter::new(crate::groups::private_file(&tmp, OpenOptions::new().create_new(true).write(true))?);
        let result = (|| {
            let mut gone = 0usize;
            each_record(source, |row, bytes| {
                if aged(&row, now) {
                    gone += 1;
                    return Ok(());
                }
                out.write_all(bytes)
            })?;
            if gone > 0 {
                out.into_inner().map_err(io::IntoInnerError::into_error)?.sync_all()?;
                std::fs::rename(&tmp, dir.join(MESSAGE_LOG))?;
            }
            Ok(gone)
        })();
        if !matches!(result, Ok(gone) if gone > 0) {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    })
}

/// When the hub removes the aged messages: at its start, then once a day; a failure is tried again
/// after a minute.
#[derive(Debug, Default)]
pub struct Retention {
    next: u64,
}

impl Retention {
    pub fn tick(&mut self, dir: &Path, now: u64) {
        if now < self.next {
            return;
        }
        self.next = now.saturating_add(match purge(dir, now) {
            Ok(_) => PURGE_EVERY_SECS,
            Err(e) => {
                eprintln!("ragon chat: could not remove old group messages: {e}");
                60
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 24 * HOUR;

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-grouplog-{tag}-{}", ragon_web_server::auth::random_hex(10)));
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn a_burst_is_counted_per_user_and_per_group_and_the_window_slides() {
        let mut limiter = Limiter::default();
        for i in 0..USER_PER_HOUR as u64 {
            assert_eq!(limiter.admit("telegram:-1", "7", 1000 + i), Admit::Yes);
        }
        assert_eq!(limiter.admit("telegram:-1", "7", 1100), Admit::No { first: true });
        assert_eq!(limiter.admit("telegram:-1", "7", 1101), Admit::No { first: false });
        assert_eq!(limiter.admit("telegram:-1", "8", 1102), Admit::Yes, "another user has their own count");
        assert_eq!(limiter.admit("telegram:-1", "7", 1000 + HOUR + 20), Admit::Yes);
        let mut limiter = Limiter::default();
        for i in 0..GROUP_PER_HOUR {
            assert_eq!(limiter.admit("matrix:!g", &format!("u{i}"), 50), Admit::Yes);
        }
        assert_eq!(limiter.admit("matrix:!g", "new", 60), Admit::No { first: true });
        assert_eq!(limiter.admit("matrix:!other", "new", 60), Admit::Yes);
        limiter.sweep(60 + HOUR);
        assert!(limiter.users.is_empty() && limiter.groups.is_empty() && limiter.told.is_empty());
    }

    #[test]
    fn the_limiter_takes_no_new_name_when_it_is_full() {
        let mut limiter = Limiter::default();
        for i in 0..KEYS {
            assert_eq!(limiter.admit(&format!("chat:{i}"), &i.to_string(), 0), Admit::Yes);
        }
        assert_eq!(limiter.admit("chat:extra", "extra", 0), Admit::No { first: false });
        limiter.sweep(HOUR);
        assert_eq!(limiter.admit("chat:extra", "extra", HOUR), Admit::Yes);
    }

    #[test]
    fn a_message_is_gone_after_thirty_days_and_not_shown_before_it_is_removed() {
        let dir = scratch("aged");
        record(&dir, 10 * DAY, "matrix:!a", "@u:n", "member", Way::In, "old question");
        record(&dir, 39 * DAY, "matrix:!a", "@u:n", "member", Way::Out, "newer answer");
        record(&dir, 39 * DAY, "matrix:!b", "@u:n", "member", Way::In, "another room");
        let shown = history(&dir, "matrix:!a", SHOWN, 41 * DAY).unwrap();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0]["text"], "newer answer");
        let mut retention = Retention::default();
        retention.tick(&dir, 41 * DAY);
        let left = std::fs::read_to_string(dir.join(MESSAGE_LOG)).unwrap();
        assert!(!left.contains("old question") && left.contains("newer answer") && left.contains("another room"));
        assert_eq!(purge(&dir, 41 * DAY).unwrap(), 0);
        assert_eq!(std::fs::read_dir(&dir).unwrap().filter(|f| f.as_ref().unwrap().file_name().to_string_lossy().ends_with(".tmp")).count(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_newest_records_are_shown_oldest_first() {
        let dir = scratch("newest");
        for i in 0..5 {
            record(&dir, 100 + i, "telegram:-1", "7", "member", Way::In, &format!("m{i}"));
        }
        let shown = history(&dir, "telegram:-1", 2, 200).unwrap();
        assert_eq!(shown.iter().map(|row| row["text"].as_str().unwrap()).collect::<Vec<_>>(), ["m3", "m4"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_line_cut_by_a_crash_or_too_long_costs_only_itself() {
        let dir = scratch("torn");
        record(&dir, 1, "telegram:-1", "7", "member", Way::In, "aged");
        let path = dir.join(MESSAGE_LOG);
        let mut torn = OpenOptions::new().append(true).open(&path).unwrap();
        torn.write_all(&vec![b'x'; RECORD_BYTES * 2 + 5]).unwrap();
        torn.write_all(b"\n{\"at\":5,\"chat\":\"tele").unwrap();
        drop(torn);
        let now = RETENTION_SECS + 100;
        record(&dir, now, "telegram:-1", "7", "member", Way::In, "after");
        assert_eq!(history(&dir, "telegram:-1", 9, now).unwrap().len(), 1);
        assert_eq!(purge(&dir, now).unwrap(), 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_removal_is_tried_again_after_a_minute() {
        let dir = scratch("retry");
        std::fs::create_dir(dir.join(MESSAGE_LOG)).unwrap();
        let mut retention = Retention::default();
        retention.tick(&dir, 1000);
        assert_eq!(retention.next, 1060);
        std::fs::remove_dir(dir.join(MESSAGE_LOG)).unwrap();
        retention.tick(&dir, 1060);
        assert_eq!(retention.next, 1060 + PURGE_EVERY_SECS);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_line_from_a_chat_cannot_drive_the_terminal() {
        let row = json!({ "at": 0, "chat": "telegram:-1", "sender": "7", "role": "member", "way": "in", "text": "a\u{1b}[2Jb\nc\u{202e}d é" });
        assert_eq!(line(&row), "1970-01-01 00:00 UTC  member 7: a\\u{1b}[2Jb\\nc\\u{202e}d é");
        let row = json!({ "at": 0, "change": "refusal", "kind": "not-a-member", "chat": "telegram:-1", "user": "9" });
        assert_eq!(line(&row), "1970-01-01 00:00 UTC  refusal not-a-member 9");
        let row = json!({ "at": 0, "change": "allow", "chat": "telegram:-1", "user": "" });
        assert_eq!(line(&row), "1970-01-01 00:00 UTC  allow");
    }

    #[cfg(unix)]
    #[test]
    fn the_logs_are_private_and_a_link_is_not_followed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("private");
        let marker = dir.join("marker");
        std::fs::write(&marker, b"unchanged").unwrap();
        std::os::unix::fs::symlink(&marker, dir.join(MESSAGE_LOG)).unwrap();
        record(&dir, 1, "telegram:-1", "7", "member", Way::In, "message");
        assert!(history(&dir, "telegram:-1", 9, 5).is_err());
        assert!(purge(&dir, 5).is_err());
        assert_eq!(std::fs::read(&marker).unwrap(), b"unchanged");
        std::fs::remove_file(dir.join(MESSAGE_LOG)).unwrap();
        record(&dir, 1, "telegram:-1", "7", "member", Way::In, "message");
        assert_eq!(std::fs::metadata(dir.join(MESSAGE_LOG)).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
