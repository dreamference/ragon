//! The group model (MESSENGER_GROUPS GR-1, GR-2, GR-4, GR-10): which groups the bot answers in,
//! who the named members are, and the role a turn runs with.
//!
//! The state is `groups.json` beside `bindings.json`, read again for every message so a change
//! (`group allow`, `group members remove`) holds from the next turn on. A user is only ever its
//! messenger's stable id, never a display name. Every change is one line in `group-admin.log`.
//!
//! The owner is the identity a pairing bound on that messenger (the hub's `is_owner`); on a node
//! without accounts every bound identity counts as the owner, which holds for 0.9.10's single-owner
//! homes. A future multi-user pairing on such a node must not inherit that: it needs its own check.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;

use serde_json::Value;
use serde_json::json;

/// What a turn may do for the person who sent it (GR-10: one role per turn, never the thread's).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The owner or a named member of the group.
    Member,
    /// Anyone else the group tags the bot with: answers only, no tools (GR-9, enforced by the
    /// answers-only profile).
    AnswersOnly,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Member => "member",
            Role::AnswersOnly => "answers-only",
        }
    }
}

/// One allowed group.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Group {
    /// The group's name, for the owner's thread list.
    pub name: String,
    /// The named members' stable user ids.
    pub members: BTreeSet<String>,
}

/// The one line an unknown group gets, once (GR-1).
/// How many told groups `groups.json` keeps in memory (red-team F4). The full history is the
/// append-only `groups-told.log`, so turnover here never tells a group twice (GR-1, Q116).
pub const TOLD_MAX: usize = 256;

pub const UNKNOWN_GROUP: &str = "I am not allowed in this group yet. The owner allows it on the primary with `ragon chat <messenger> group allow <group>`; until then I stay silent.";

/// The allowed groups and the unknown ones already told.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Groups {
    allowed: BTreeMap<String, Group>,
    /// The most recently told groups, oldest first, at most `TOLD_MAX`: a cache of the durable log.
    told: Vec<String>,
}

fn path(dir: &Path) -> PathBuf {
    dir.join("groups.json")
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}

impl Groups {
    /// Reads `groups.json`; nothing is allowed when there is none or it is unreadable.
    pub fn load(dir: &Path) -> Groups {
        let value: Value = std::fs::read_to_string(path(dir)).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null);
        let strings = |item: &Value, field: &str| -> BTreeSet<String> {
            item.get(field).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
        };
        let mut allowed = BTreeMap::new();
        if let Some(items) = value.get("allowed").and_then(Value::as_object) {
            for (chat, item) in items {
                let name = item.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
                allowed.insert(chat.clone(), Group { name, members: strings(item, "members") });
            }
        }
        let mut told: Vec<String> = Vec::new();
        for chat in value.get("told").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            if !told.iter().any(|seen| seen == chat) {
                told.push(chat.to_string());
            }
        }
        if told.len() > TOLD_MAX {
            told.drain(..told.len() - TOLD_MAX);
        }
        Groups { allowed, told }
    }

    /// Saves the groups, mode 0600.
    ///
    /// # Errors
    /// The file cannot be written.
    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let allowed: serde_json::Map<String, Value> = self
            .allowed
            .iter()
            .map(|(chat, group)| (chat.clone(), json!({ "name": group.name, "members": group.members })))
            .collect();
        let text = serde_json::to_string_pretty(&json!({ "allowed": allowed, "told": self.told }))?;
        std::fs::create_dir_all(dir)?;
        crate::bindings::write_private(&path(dir), &text)
    }

    /// Whether the bot answers in `chat` (GR-1). Anything not listed is not allowed.
    pub fn is_allowed(&self, chat: &str) -> bool {
        self.allowed.contains_key(chat)
    }

    pub fn group(&self, chat: &str) -> Option<&Group> {
        self.allowed.get(chat)
    }

    /// Allows a group (its name is for the thread list); false when it already was.
    fn allow(&mut self, chat: &str, name: &str) -> bool {
        if self.allowed.contains_key(chat) {
            return false;
        }
        self.told.retain(|seen| seen != chat);
        self.allowed.insert(chat.to_string(), Group { name: name.trim().to_string(), members: BTreeSet::new() });
        true
    }

    /// Stops answering in a group and forgets its named members; false when it was not allowed.
    fn disallow(&mut self, chat: &str) -> bool {
        self.allowed.remove(chat).is_some()
    }

    /// Names a member by id (GR-2); false when the group is not allowed, the id is not an id, or
    /// the member was named already.
    fn add_member(&mut self, chat: &str, user: &str) -> bool {
        let user = user.trim();
        valid_id(user) && self.allowed.get_mut(chat).is_some_and(|group| group.members.insert(user.to_string()))
    }

    fn remove_member(&mut self, chat: &str, user: &str) -> bool {
        self.allowed.get_mut(chat).is_some_and(|group| group.members.remove(user.trim()))
    }

    /// The role of `sender` in `chat` for one turn (GR-2, GR-10): `owner` is the adapter's own
    /// answer for the paired owner. Not allowed, or not named: answers only.
    pub fn role(&self, chat: &str, sender: &str, owner: bool) -> Role {
        match self.allowed.get(chat) {
            Some(group) if owner || group.members.contains(sender) => Role::Member,
            _ => Role::AnswersOnly,
        }
    }

    /// Notes that an unknown group was told the owner's step; true the first time only (GR-1).
    /// Memory is bounded (`TOLD_MAX`, oldest dropped) but the history is durable: every notice is
    /// one line of `groups-told.log` (append-only, JSON string per line), checked before a notice
    /// is allowed, so a group told once is never told again after turnover or a reload (Q116).
    /// Fail closed: if the log cannot be read or the new line cannot be written, no notice.
    pub fn mark_told(&mut self, dir: &Path, chat: &str) -> bool {
        if self.is_allowed(chat) || self.told.iter().any(|seen| seen == chat) || chat.len() > 512 {
            return false;
        }
        let Ok(line) = serde_json::to_string(chat) else { return false };
        match std::fs::read_to_string(told_log(dir)) {
            Ok(text) => {
                if text.lines().any(|seen| seen == line) {
                    return false;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
        if append_private(&told_log(dir), &line).is_err() {
            return false;
        }
        if self.told.len() >= TOLD_MAX {
            self.told.remove(0);
        }
        self.told.push(chat.to_string());
        true
    }
}

fn told_log(dir: &Path) -> PathBuf {
    dir.join("groups-told.log")
}

fn append_private(path: &Path, line: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(format!("{line}\n").as_bytes())
}

/// A change the owner makes to the groups (`group allow`, `group members add`, the Admin UI).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change<'a> {
    Allow { chat: &'a str, name: &'a str },
    Disallow { chat: &'a str },
    AddMember { chat: &'a str, user: &'a str },
    RemoveMember { chat: &'a str, user: &'a str },
}

impl Groups {
    /// Makes one change: read, change, save, and one `group-admin.log` line (GR-2). The only way
    /// the groups change, so no caller can skip the log. False, with nothing written, when the
    /// change was not one (already allowed, unknown group, not named).
    ///
    /// # Errors
    /// The groups cannot be saved.
    pub fn apply(dir: &Path, change: &Change<'_>) -> std::io::Result<bool> {
        let mut groups = Groups::load(dir);
        let (done, label, chat, user) = match *change {
            Change::Allow { chat, name } => (groups.allow(chat, name), "allow", chat, ""),
            Change::Disallow { chat } => (groups.disallow(chat), "disallow", chat, ""),
            Change::AddMember { chat, user } => (groups.add_member(chat, user), "member-add", chat, user.trim()),
            Change::RemoveMember { chat, user } => (groups.remove_member(chat, user), "member-remove", chat, user.trim()),
        };
        if done {
            groups.save(dir)?;
            log_change(dir, label, chat, user);
        }
        Ok(done)
    }
}

/// Appends one line to `group-admin.log` (GR-2, §7): the change, the group and the user id; never
/// message text.
fn log_change(dir: &Path, change: &str, chat: &str, user: &str) {
    use std::io::Write;
    let line = json!({ "at": crate::store::now_secs(), "change": change, "chat": chat, "user": user });
    let _ = std::fs::create_dir_all(dir);
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    if let Ok(mut file) = options.open(dir.join("group-admin.log")) {
        let _ = writeln!(file, "{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh directory this test alone owns: `create_dir` fails on an existing one, so a
    /// directory that was there before is never taken over or deleted.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Scratch {
            Scratch::under(&std::env::temp_dir(), label)
        }

        /// Retries only `AlreadyExists`; any other error is surfaced, never retried forever.
        fn under(root: &Path, label: &str) -> Scratch {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            loop {
                let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
                let dir = root.join(format!("ragon-groups-{label}-{}-{n}-{nanos}", std::process::id()));
                match std::fs::create_dir(&dir) {
                    Ok(()) => return Scratch(dir),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("cannot create the scratch directory {}: {e}", dir.display()),
                }
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn roles_follow_ids_and_unknown_groups_get_nothing() {
        let mut groups = Groups::default();
        assert_eq!(groups.role("telegram:-1", "7", false), Role::AnswersOnly);
        assert!(groups.allow("telegram:-1", "Team"));
        assert!(!groups.allow("telegram:-1", "Again"));
        assert!(groups.add_member("telegram:-1", "7"));
        assert!(!groups.add_member("telegram:-2", "7"));
        assert!(!groups.add_member("telegram:-1", "two words"));
        assert_eq!(groups.role("telegram:-1", "7", false), Role::Member);
        assert_eq!(groups.role("telegram:-1", "8", false), Role::AnswersOnly);
        assert_eq!(groups.role("telegram:-1", "8", true), Role::Member);
        assert_eq!(groups.role("telegram:-2", "7", true), Role::AnswersOnly);
        assert!(groups.remove_member("telegram:-1", "7"));
        assert_eq!(groups.role("telegram:-1", "7", false), Role::AnswersOnly);
    }

    #[test]
    fn every_change_is_one_log_line_with_ids_and_no_text() {
        let scratch = Scratch::new("log");
        let dir = scratch.0.clone();
        assert!(Groups::apply(&dir, &Change::Allow { chat: "matrix:!a", name: "Room" }).unwrap());
        assert!(!Groups::apply(&dir, &Change::Allow { chat: "matrix:!a", name: "Room" }).unwrap());
        assert!(Groups::apply(&dir, &Change::AddMember { chat: "matrix:!a", user: "@u:node" }).unwrap());
        assert!(Groups::apply(&dir, &Change::RemoveMember { chat: "matrix:!a", user: "@u:node" }).unwrap());
        assert!(Groups::apply(&dir, &Change::Disallow { chat: "matrix:!a" }).unwrap());
        let log = std::fs::read_to_string(dir.join("group-admin.log")).unwrap();
        let changes: Vec<String> = log.lines().map(|line| serde_json::from_str::<Value>(line).unwrap()["change"].as_str().unwrap().to_string()).collect();
        assert_eq!(changes, ["allow", "member-add", "member-remove", "disallow"]);
        assert!(log.contains("@u:node") && !log.contains("Room"));
        assert!(!Groups::load(&dir).is_allowed("matrix:!a"));
    }

    #[test]
    fn the_told_cache_is_capped_but_the_history_is_durable() {
        let scratch = Scratch::new("cap");
        let dir = scratch.0.clone();
        let mut groups = Groups::default();
        for i in 0..TOLD_MAX + 10 {
            assert!(groups.mark_told(&dir, &format!("telegram:-{i}")));
        }
        assert_eq!(groups.told.len(), TOLD_MAX, "memory stays bounded");
        assert!(groups.mark_told(&dir, "telegram:-new"), "a NEW group after saturation is still told once (GR-1)");
        assert!(!groups.mark_told(&dir, "telegram:-new"));
        assert!(!groups.mark_told(&dir, "telegram:-0"), "a group told before turnover is not told again");
        groups.save(&dir).unwrap();
        assert!(std::fs::metadata(dir.join("groups.json")).unwrap().len() < 16 * 1024);
        let mut again = Groups::load(&dir);
        assert!(!again.mark_told(&dir, "telegram:-0"), "nor after a reload");
        assert!(!again.mark_told(&dir, "telegram:-new"));
        assert!(again.mark_told(&dir, "telegram:-other"), "a new group after the reload is told");
    }

    #[test]
    fn an_unwritable_history_tells_no_group() {
        let scratch = Scratch::new("failclosed");
        let dir = scratch.0.clone();
        std::fs::create_dir(dir.join("groups-told.log")).unwrap();
        let mut groups = Groups::default();
        assert!(!groups.mark_told(&dir, "telegram:-1"), "fail closed: no durable record, no notice");
        assert!(groups.told.is_empty());
    }

    #[test]
    fn the_unknown_group_is_told_once_and_saved() {
        let scratch = Scratch::new("told");
        let dir = scratch.0.clone();
        let mut groups = Groups::load(&dir);
        assert!(groups.mark_told(&dir, "matrix:!a"));
        assert!(!groups.mark_told(&dir, "matrix:!a"));
        groups.save(&dir).unwrap();
        let mut again = Groups::load(&dir);
        assert!(!again.mark_told(&dir, "matrix:!a"));
        again.allow("matrix:!a", "Room");
        assert!(!again.mark_told(&dir, "matrix:!a"));
    }

    #[test]
    fn a_scratch_dir_is_fresh_and_cleans_up_only_itself() {
        let a = Scratch::new("same");
        let b = Scratch::new("same");
        assert_ne!(a.0, b.0);
        // The pre-existing directory lives under a root this test owns, never at a guessable path.
        let root = Scratch::new("root");
        let old = root.0.join("preexisting");
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("keep"), "x").unwrap();
        drop(Scratch::under(&root.0, "same"));
        assert!(old.join("keep").exists(), "a directory that was there before is untouched");
    }

    #[test]
    #[should_panic(expected = "cannot create the scratch directory")]
    fn a_scratch_dir_error_other_than_exists_is_surfaced_not_retried() {
        let root = Scratch::new("missing-root");
        let gone = root.0.join("not-there");
        let _ = Scratch::under(&gone, "x");
    }
}
