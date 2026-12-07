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

/// Messengers whose bot has no group delivery as far as the vendor's documentation says (KW0's
/// live findings are pending, MESSENGER_GROUPS GR8): WeChat's iLink bot is one to one and a
/// KakaoTalk channel chatbot answers one-to-one chats only. A group of these is never allowed, and
/// never answered, whatever `groups.json` says; the gap is the owner's to see (KAKAO_WECHAT KW-5).
pub const NO_GROUP_DELIVERY: [&str; 2] = ["wechat", "kakao"];

/// The line `ragon chat wechat group ...` and `ragon chat kakao group ...` give.
pub const NO_GROUP_LINE: &str = "WeChat (iLink) and KakaoTalk channel chatbots talk one to one only: this bot cannot be added to a group there. WeCom, Telegram, Discord, Matrix and Signal have groups.";

fn has_group_delivery(chat: &str) -> bool {
    let adapter = chat.split(':').next().unwrap_or_default();
    !NO_GROUP_DELIVERY.contains(&adapter)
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
            .map(|(chat, group)| (chat.clone(), json!({ "name": group.name, "members": group.members })))
            .collect();
        let text = serde_json::to_string_pretty(&json!({ "allowed": allowed, "told": self.told }))?;
        std::fs::create_dir_all(dir)?;
        crate::bindings::write_private(&path(dir), &text)
    }

    /// Whether the bot answers in `chat` (GR-1). Anything not listed is not allowed.
    pub fn is_allowed(&self, chat: &str) -> bool {
        has_group_delivery(chat) && self.allowed.contains_key(chat)
    }

    /// The keys of every allowed group.
    pub fn chats(&self) -> impl Iterator<Item = &String> {
        self.allowed.keys()
    }

    pub fn group(&self, chat: &str) -> Option<&Group> {
        self.allowed.get(chat).filter(|_| has_group_delivery(chat))
    }

    /// Allows a group (its name is for the thread list); false when it already was.
    fn allow(&mut self, chat: &str, name: &str) -> bool {
        if self.allowed.contains_key(chat) || !has_group_delivery(chat) {
            return false;
        }
        self.told.remove(chat);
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
        match self.allowed.get(chat).filter(|_| has_group_delivery(chat)) {
            Some(group) if owner || group.members.contains(sender) => Role::Member,
            _ => Role::AnswersOnly,
        }
    }

    /// Notes that an unknown group was told the owner's step; true the first time only (GR-1).
    pub fn mark_told(&mut self, chat: &str) -> bool {
        has_group_delivery(chat) && !self.is_allowed(chat) && self.told.insert(chat.to_string())
    }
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

    #[test]
    fn wechat_and_kakao_groups_are_never_allowed_even_from_a_hand_edited_file() {
        let dir = std::env::temp_dir().join(format!("ragon-chat-nogroup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for chat in ["wechat:~g1", "wechat:g1", "kakao:g1", "kakao:~g1"] {
            assert!(!Groups::apply(&dir, &Change::Allow { chat, name: "x" }).unwrap(), "{chat}");
            assert!(!Groups::default().clone().mark_told(chat), "no line is said in {chat}");
        }
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("groups.json"), r#"{"allowed":{"wechat:~g1":{"name":"x","members":["u"]},"kakao:g2":{"name":"y","members":[]},"wecom:~g3":{"name":"z","members":[]}}}"#).unwrap();
        let groups = Groups::load(&dir);
        assert!(!groups.is_allowed("wechat:~g1") && !groups.is_allowed("kakao:g2"), "a hand-edited entry is not an allowance");
        assert!(groups.group("wechat:~g1").is_none());
        assert_eq!(groups.role("wechat:~g1", "u", true), Role::AnswersOnly);
        assert!(groups.is_allowed("wecom:~g3"));
        let _ = std::fs::remove_dir_all(&dir);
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
        let dir = std::env::temp_dir().join(format!("ragon-groups-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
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
}
