//! Limits and records for groups (MESSENGER_GROUPS GR-11, GR-12, GR-14, GR-15).
//!
//! The rate limiter counts answers-only turns per messenger user and per group; the size rules cut
//! a tagged message and refuse a big file; the admin log (`group-log.jsonl`) holds each tagged
//! message and answer for 30 days with the sender's id and role, and a daily purge removes the aged
//! lines. Refusals are lines in `group-admin.log`, read back per group for the Admin UI. Every
//! function takes the time as an argument, so a test moves the clock.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::io::Write;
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
        let user_key = format!("{}\u{1f}{sender}", crate::hub::adapter_of(chat));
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

fn append(dir: &Path, name: &str, line: &Value) {
    let _ = std::fs::create_dir_all(dir);
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    if let Ok(mut file) = options.open(dir.join(name)) {
        let _ = writeln!(file, "{line}");
    }
}

/// Records a tagged message or an answer (GR-14): time, group, sender id and role, text. Never call
/// it for an untagged message.
pub fn record(dir: &Path, now: u64, chat: &str, sender: &str, role: &str, way: Way, text: &str) {
    let way = if way == Way::In { "in" } else { "out" };
    append(dir, "group-log.jsonl", &json!({ "at": now, "chat": chat, "sender": sender, "role": role, "way": way, "text": text }));
}

/// A refusal in a group (GR-15): one line in `group-admin.log`, ids and a kind, never text.
pub fn refusal(dir: &Path, now: u64, chat: &str, sender: &str, kind: &str) {
    append(dir, "group-admin.log", &json!({ "at": now, "change": "refusal", "kind": kind, "chat": chat, "user": sender }));
}

fn lines(dir: &Path, name: &str, chat: &str) -> Vec<Value> {
    let text = std::fs::read_to_string(dir.join(name)).unwrap_or_default();
    text.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()).filter(|v| v["chat"] == chat).collect()
}

/// What the Admin UI shows for one group: role changes and refusals, oldest first (GR-15).
pub fn admin_lines(dir: &Path, chat: &str) -> Vec<Value> {
    lines(dir, "group-admin.log", chat)
}

/// The group's message log for the admin, oldest first (GR-14).
pub fn log_lines(dir: &Path, chat: &str) -> Vec<Value> {
    lines(dir, "group-log.jsonl", chat)
}

/// Removes the message log's lines older than 30 days; returns how many went.
pub fn purge(dir: &Path, now: u64) -> usize {
    let path = dir.join("group-log.jsonl");
    let Ok(text) = std::fs::read_to_string(&path) else { return 0 };
    let (mut kept, mut gone) = (String::new(), 0);
    for line in text.lines() {
        let at = serde_json::from_str::<Value>(line).ok().and_then(|v| v["at"].as_u64());
        if at.is_some_and(|at| now.saturating_sub(at) <= RETENTION_SECS) {
            kept.push_str(line);
            kept.push('\n');
        } else {
            gone += 1;
        }
    }
    if gone > 0 {
        let _ = crate::bindings::write_private(&path, &kept);
    }
    gone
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
        assert_eq!(purge(&dir, 41 * day), 1);
        let kept = log_lines(&dir, "matrix:!a");
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0]["way"], "out");
        assert!(!std::fs::read_to_string(dir.join("group-log.jsonl")).unwrap().contains("old question"));
        assert_eq!(purge(&dir, 41 * day), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
