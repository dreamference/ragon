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
use std::collections::VecDeque;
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
    /// The one folder or repository the group's tasks run in (GR-6). None: answers only for
    /// everyone, the owner included (question Q118).
    pub folder: Option<String>,
}

/// The one line an unknown group gets, once (GR-1).
pub const UNKNOWN_GROUP: &str = "I am not allowed in this group yet. The owner allows it on the primary with `ragon chat <messenger> group allow <group>`; until then I stay silent.";

/// The allowed groups and the unknown ones already told.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Groups {
    allowed: BTreeMap<String, Group>,
    told: BTreeSet<String>,
}

fn path(dir: &Path) -> PathBuf {
    dir.join("groups.json")
}

/// A folder the owner binds a group to: an absolute path with no `..` step, no control character
/// and no line break, so a name cannot be made to point outside what the owner typed.
pub fn valid_folder(folder: &str) -> bool {
    let path = Path::new(folder);
    !folder.is_empty()
        && folder.len() <= 1024
        && path.is_absolute()
        && !folder.chars().any(char::is_control)
        && !path.components().any(|part| matches!(part, std::path::Component::ParentDir))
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
                let folder = item.get("folder").and_then(Value::as_str).filter(|folder| valid_folder(folder)).map(str::to_string);
                allowed.insert(chat.clone(), Group { name, members: strings(item, "members"), folder });
            }
        }
        Groups { allowed, told: strings(&value, "told") }
    }

    /// Saves the groups, mode 0600.
    ///
    /// # Errors
    /// The file cannot be written.
    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let allowed: serde_json::Map<String, Value> = self
            .allowed
            .iter()
            .map(|(chat, group)| (chat.clone(), json!({ "name": group.name, "members": group.members, "folder": group.folder })))
            .collect();
        let text = serde_json::to_string_pretty(&json!({ "allowed": allowed, "told": self.told }))?;
        std::fs::create_dir_all(dir)?;
        crate::bindings::write_private(&path(dir), &text)
    }

    /// Every allowed group, by chat key.
    pub fn allowed(&self) -> impl Iterator<Item = (&String, &Group)> {
        self.allowed.iter()
    }

    /// Whether the bot answers in `chat` (GR-1). Anything not listed is not allowed.
    pub fn is_allowed(&self, chat: &str) -> bool {
        self.allowed.contains_key(chat)
    }

    pub fn group(&self, chat: &str) -> Option<&Group> {
        self.allowed.get(chat)
    }

    /// The folder the group's tasks run in (GR-6); None means answers only for everyone.
    pub fn folder(&self, chat: &str) -> Option<&str> {
        self.allowed.get(chat).and_then(|group| group.folder.as_deref())
    }

    /// The role of `sender` for a task: a member's, and only in a group that has a folder (GR-6,
    /// Q118). Anyone else, or a group with no folder, is answers only.
    pub fn task_role(&self, chat: &str, sender: &str, owner: bool) -> Role {
        match (self.role(chat, sender, owner), self.folder(chat)) {
            (Role::Member, Some(_)) => Role::Member,
            _ => Role::AnswersOnly,
        }
    }

    fn set_folder(&mut self, chat: &str, folder: Option<&str>) -> bool {
        let folder = folder.map(str::trim);
        if folder.is_some_and(|folder| !valid_folder(folder)) {
            return false;
        }
        match self.allowed.get_mut(chat) {
            Some(group) if group.folder.as_deref() != folder => {
                group.folder = folder.map(str::to_string);
                true
            }
            _ => false,
        }
    }

    /// Allows a group (its name is for the thread list); false when it already was.
    fn allow(&mut self, chat: &str, name: &str) -> bool {
        if self.allowed.contains_key(chat) {
            return false;
        }
        self.told.remove(chat);
        self.allowed.insert(chat.to_string(), Group { name: name.trim().to_string(), members: BTreeSet::new(), folder: None });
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
    pub fn mark_told(&mut self, chat: &str) -> bool {
        !self.is_allowed(chat) && self.told.insert(chat.to_string())
    }
}

/// The folder a group's thread was started in, kept beside the groups (`group-threads.json`): a
/// thread runs where it began, so a group whose folder changed starts a new thread instead of
/// carrying the old folder's tools into the new binding (GR-6).
pub fn thread_folder(dir: &Path, chat: &str) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("group-threads.json")).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value.get(chat)?.as_str().map(str::to_string)
}

/// Records the folder a group's new thread was started in.
pub fn set_thread_folder(dir: &Path, chat: &str, folder: &str) {
    let mut value: serde_json::Map<String, Value> =
        std::fs::read_to_string(dir.join("group-threads.json")).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    value.insert(chat.to_string(), Value::String(folder.to_string()));
    let _ = std::fs::create_dir_all(dir);
    if let Ok(text) = serde_json::to_string_pretty(&value) {
        let _ = crate::bindings::write_private(&dir.join("group-threads.json"), &text);
    }
}

/// A change the owner makes to the groups (`group allow`, `group members add`, the Admin UI).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change<'a> {
    Allow { chat: &'a str, name: &'a str },
    Disallow { chat: &'a str },
    AddMember { chat: &'a str, user: &'a str },
    RemoveMember { chat: &'a str, user: &'a str },
    /// Binds the group to one folder or repository on the nodes (GR-6).
    SetFolder { chat: &'a str, folder: &'a str },
    /// Takes the folder away: answers only for everyone again.
    ClearFolder { chat: &'a str },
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
            Change::SetFolder { chat, folder } => (groups.set_folder(chat, Some(folder)), "folder-set", chat, folder.trim()),
            Change::ClearFolder { chat } => (groups.set_folder(chat, None), "folder-clear", chat, ""),
        };
        if done {
            groups.save(dir)?;
            log_change(dir, label, chat, user);
        }
        Ok(done)
    }
}

/// Answers-only turns allowed per hour for one messenger user (GR-11, owner answer Q120).
pub const ANSWERS_PER_USER_HOUR: usize = 10;
/// Answers-only turns allowed per hour for one group (GR-11).
pub const ANSWERS_PER_GROUP_HOUR: usize = 60;
/// The window both limits count in, and how often the one refusal line is said.
pub const RATE_WINDOW_S: u64 = 3600;
/// Most users and groups the counters follow at once. Past it a new one is refused (fail closed)
/// until old ones age out, so a flood of ids cannot grow the memory or slip past a limit.
const RATE_TRACKED_MAX: usize = 4096;

/// What the limit says of one answers-only turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RateVerdict {
    Allowed,
    /// Over the limit; `tell` is true the first time in an hour, for the one line.
    User { tell: bool },
    Group { tell: bool },
}

/// The counters of GR-11, kept on the primary in memory: a restart empties them, which only
/// loosens a limit for the hour already spent (the hub's own queue caps still hold).
/// Driven by a clock in seconds.
#[derive(Debug, Default)]
pub struct RateLimits {
    users: BTreeMap<(String, String), VecDeque<u64>>,
    groups: BTreeMap<String, VecDeque<u64>>,
    told: BTreeMap<String, u64>,
}

fn prune(window: &mut VecDeque<u64>, now: u64) {
    while window.front().is_some_and(|at| now.saturating_sub(*at) >= RATE_WINDOW_S) {
        window.pop_front();
    }
}

impl RateLimits {
    /// Counts one answers-only turn of `sender` (their messenger and stable id) in `chat`, or says
    /// which limit it is over. A refused turn is not counted, so asking again does not extend the
    /// wait. Tasks from named members never reach this.
    pub fn check_answers(&mut self, chat: &str, sender: &str, now: u64) -> RateVerdict {
        let user = (chat.split(':').next().unwrap_or_default().to_string(), sender.to_string());
        self.told.retain(|_, at| now.saturating_sub(*at) < RATE_WINDOW_S);
        if self.users.len() >= RATE_TRACKED_MAX || self.groups.len() >= RATE_TRACKED_MAX {
            self.users.retain(|_, window| {
                prune(window, now);
                !window.is_empty()
            });
            self.groups.retain(|_, window| {
                prune(window, now);
                !window.is_empty()
            });
        }
        let new_user = !self.users.contains_key(&user);
        let new_group = !self.groups.contains_key(chat);
        if (new_user && self.users.len() >= RATE_TRACKED_MAX) || (new_group && self.groups.len() >= RATE_TRACKED_MAX) {
            return RateVerdict::User { tell: false };
        }
        let user_window = self.users.entry(user.clone()).or_default();
        prune(user_window, now);
        let user_over = user_window.len() >= ANSWERS_PER_USER_HOUR;
        let group_window = self.groups.entry(chat.to_string()).or_default();
        prune(group_window, now);
        let group_over = group_window.len() >= ANSWERS_PER_GROUP_HOUR;
        if !user_over && !group_over {
            self.users.entry(user).or_default().push_back(now);
            self.groups.entry(chat.to_string()).or_default().push_back(now);
            return RateVerdict::Allowed;
        }
        if new_user && self.users.get(&user).is_some_and(VecDeque::is_empty) {
            self.users.remove(&user);
        }
        if user_over {
            let key = format!("u\u{1f}{}\u{1f}{}\u{1f}{chat}", user.0, user.1);
            RateVerdict::User { tell: self.tell_once(key, now) }
        } else {
            RateVerdict::Group { tell: self.tell_once(format!("g\u{1f}{chat}"), now) }
        }
    }

    /// True, and the time noted, only when no line was said under `key` in the last window. A
    /// suppressed refusal leaves the time of the line actually said, so sustained traffic cannot
    /// push the next line out (GR-11).
    fn tell_once(&mut self, key: String, now: u64) -> bool {
        if self.told.contains_key(&key) {
            return false;
        }
        self.told.insert(key, now);
        true
    }

    /// Takes back the count `check_answers` made at `now` for a turn that did not start (the
    /// answers backend busy or unreachable): a refusal the user did not cause costs no allowance.
    pub fn refund_answers(&mut self, chat: &str, sender: &str, now: u64) {
        let user = (chat.split(':').next().unwrap_or_default().to_string(), sender.to_string());
        for window in [self.users.get_mut(&user), self.groups.get_mut(chat)].into_iter().flatten() {
            if let Some(at) = window.iter().rposition(|at| *at == now) {
                window.remove(at);
            }
        }
    }
}

/// The one line a user over the limit gets, once an hour (GR-11).
pub const USER_OVER_LIMIT: &str = "That is more questions than I can answer for one person this hour: ask again a little later.";
/// The one line a group over the limit gets, once an hour (GR-11).
pub const GROUP_OVER_LIMIT: &str = "This group has used its questions for this hour: ask again a little later.";

/// Appends a refusal to `group-admin.log` for the Admin UI's per-group list (GR-15): the kind, the
/// group and the user id; never message text.
pub fn log_refusal(dir: &Path, kind: &str, chat: &str, user: &str) {
    log_change(dir, kind, chat, user);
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
    fn a_task_needs_a_member_and_a_folder() {
        let mut groups = Groups::default();
        assert!(groups.allow("telegram:-1", "Team"));
        assert!(groups.add_member("telegram:-1", "7"));
        assert_eq!(groups.task_role("telegram:-1", "7", true), Role::AnswersOnly, "no folder: answers only, the owner too");
        for bad in ["", "relative/dir", "/srv/../etc", "/srv/a\nb", "/srv/a\u{7}"] {
            assert!(!groups.set_folder("telegram:-1", Some(bad)), "{bad:?}");
        }
        assert!(groups.set_folder("telegram:-1", Some("/srv/project")));
        assert!(!groups.set_folder("telegram:-1", Some("/srv/project")));
        assert_eq!(groups.task_role("telegram:-1", "7", false), Role::Member);
        assert_eq!(groups.task_role("telegram:-1", "8", false), Role::AnswersOnly);
        assert_eq!(groups.task_role("telegram:-2", "7", true), Role::AnswersOnly);
        assert!(groups.set_folder("telegram:-1", None));
        assert_eq!(groups.task_role("telegram:-1", "7", true), Role::AnswersOnly);
    }

    #[test]
    fn every_change_is_one_log_line_with_ids_and_no_text() {
        let dir = std::env::temp_dir().join(format!("ragon-groups-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(Groups::apply(&dir, &Change::Allow { chat: "matrix:!a", name: "Room" }).unwrap());
        assert!(!Groups::apply(&dir, &Change::Allow { chat: "matrix:!a", name: "Room" }).unwrap());
        assert!(Groups::apply(&dir, &Change::AddMember { chat: "matrix:!a", user: "@u:node" }).unwrap());
        assert!(Groups::apply(&dir, &Change::RemoveMember { chat: "matrix:!a", user: "@u:node" }).unwrap());
        assert!(Groups::apply(&dir, &Change::SetFolder { chat: "matrix:!a", folder: "/srv/p" }).unwrap());
        assert!(!Groups::apply(&dir, &Change::SetFolder { chat: "matrix:!a", folder: "/srv/../p" }).unwrap());
        assert_eq!(Groups::load(&dir).folder("matrix:!a"), Some("/srv/p"));
        assert!(Groups::apply(&dir, &Change::ClearFolder { chat: "matrix:!a" }).unwrap());
        assert!(Groups::apply(&dir, &Change::Disallow { chat: "matrix:!a" }).unwrap());
        let log = std::fs::read_to_string(dir.join("group-admin.log")).unwrap();
        let changes: Vec<String> = log.lines().map(|line| serde_json::from_str::<Value>(line).unwrap()["change"].as_str().unwrap().to_string()).collect();
        assert_eq!(changes, ["allow", "member-add", "member-remove", "folder-set", "folder-clear", "disallow"]);
        assert!(log.contains("@u:node") && !log.contains("Room"));
        assert!(!Groups::load(&dir).is_allowed("matrix:!a"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_unknown_group_is_told_once_and_saved() {
        let dir = std::env::temp_dir().join(format!("ragon-groups-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut groups = Groups::load(&dir);
        assert!(groups.mark_told("matrix:!a"));
        assert!(!groups.mark_told("matrix:!a"));
        groups.save(&dir).unwrap();
        let mut again = Groups::load(&dir);
        assert!(!again.mark_told("matrix:!a"));
        again.allow("matrix:!a", "Room");
        assert!(!again.mark_told("matrix:!a"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn answers_are_limited_per_user_and_per_group_and_the_line_is_said_once() {
        let mut limits = RateLimits::default();
        for i in 0..ANSWERS_PER_USER_HOUR as u64 {
            assert_eq!(limits.check_answers("telegram:-1", "7", 100 + i), RateVerdict::Allowed);
        }
        assert_eq!(limits.check_answers("telegram:-1", "7", 200), RateVerdict::User { tell: true });
        assert_eq!(limits.check_answers("telegram:-1", "7", 300), RateVerdict::User { tell: false });
        // Another user in the group, and the same user elsewhere on another messenger, are not over.
        assert_eq!(limits.check_answers("telegram:-1", "8", 300), RateVerdict::Allowed);
        assert_eq!(limits.check_answers("discord:9", "7", 300), RateVerdict::Allowed);
        // The same user in another group of the same messenger is still over (counted per user).
        assert_eq!(limits.check_answers("telegram:-2", "7", 300), RateVerdict::User { tell: true });
        // An hour after the first, one slot is free again; the refused ones did not extend it.
        assert_eq!(limits.check_answers("telegram:-1", "7", 100 + RATE_WINDOW_S), RateVerdict::Allowed);
        // The line is said once per user and group while the user stays over.
        let mut later = RateLimits::default();
        for _ in 0..ANSWERS_PER_USER_HOUR {
            assert_eq!(later.check_answers("telegram:-1", "7", 3000), RateVerdict::Allowed);
        }
        assert_eq!(later.check_answers("telegram:-1", "7", 3001), RateVerdict::User { tell: true });
        assert_eq!(later.check_answers("telegram:-1", "7", 3002), RateVerdict::User { tell: false });
    }

    #[test]
    fn the_line_is_said_again_an_hour_after_the_last_one_said_whatever_was_refused_between() {
        let mut limits = RateLimits::default();
        let key = ("telegram".to_string(), "7".to_string());
        for _ in 0..ANSWERS_PER_USER_HOUR {
            assert_eq!(limits.check_answers("telegram:-1", "7", 100), RateVerdict::Allowed);
        }
        assert_eq!(limits.check_answers("telegram:-1", "7", 200), RateVerdict::User { tell: true });
        let mut said = vec![200];
        let mut now = 200;
        while now < 200 + 3 * RATE_WINDOW_S + 100 {
            now += 600;
            // Keep the user's own window full so it stays over.
            for _ in 0..ANSWERS_PER_USER_HOUR {
                limits.users.get_mut(&key).unwrap().push_back(now);
            }
            if limits.check_answers("telegram:-1", "7", now) == (RateVerdict::User { tell: true }) {
                said.push(now);
            }
        }
        assert_eq!(said, vec![200, 200 + RATE_WINDOW_S, 200 + 2 * RATE_WINDOW_S, 200 + 3 * RATE_WINDOW_S], "one line an hour");
    }

    #[test]
    fn a_refunded_turn_gives_back_both_counts() {
        let mut limits = RateLimits::default();
        for i in 0..ANSWERS_PER_USER_HOUR as u64 {
            assert_eq!(limits.check_answers("telegram:-1", "7", 100 + i), RateVerdict::Allowed);
        }
        limits.refund_answers("telegram:-1", "7", 100 + 9);
        assert_eq!(limits.groups["telegram:-1"].len(), ANSWERS_PER_USER_HOUR - 1);
        assert_eq!(limits.check_answers("telegram:-1", "7", 200), RateVerdict::Allowed, "the refunded slot is free");
        assert_eq!(limits.check_answers("telegram:-1", "7", 201), RateVerdict::User { tell: true });
    }

    #[test]
    fn a_group_has_its_own_hourly_limit_whoever_asks() {
        let mut limits = RateLimits::default();
        for i in 0..ANSWERS_PER_GROUP_HOUR {
            assert_eq!(limits.check_answers("matrix:!a", &format!("u{i}"), 1000), RateVerdict::Allowed, "{i}");
        }
        assert_eq!(limits.check_answers("matrix:!a", "fresh", 1001), RateVerdict::Group { tell: true });
        assert_eq!(limits.check_answers("matrix:!a", "other", 1002), RateVerdict::Group { tell: false });
        assert_eq!(limits.check_answers("matrix:!b", "fresh", 1002), RateVerdict::Allowed);
        assert_eq!(limits.check_answers("matrix:!a", "fresh", 1000 + RATE_WINDOW_S), RateVerdict::Allowed);
    }

    #[test]
    fn a_flood_of_new_ids_is_refused_not_tracked_without_bound() {
        let mut limits = RateLimits::default();
        for i in 0..RATE_TRACKED_MAX {
            assert_eq!(limits.check_answers("telegram:-1", &format!("u{i}"), 10), RateVerdict::Allowed, "{i}");
            if i % 50 == 49 {
                // Keep the group under its own limit: only the user table is under test.
                limits.groups.clear();
            }
        }
        limits.groups.clear();
        assert!(matches!(limits.check_answers("telegram:-1", "one-more", 11), RateVerdict::User { tell: false }));
        assert!(limits.users.len() <= RATE_TRACKED_MAX);
        // Once the old ones age out, a new user is served again.
        assert_eq!(limits.check_answers("telegram:-1", "one-more", 10 + RATE_WINDOW_S), RateVerdict::Allowed);
    }
}
