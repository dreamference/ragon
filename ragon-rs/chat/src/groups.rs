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
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
#[cfg(test)]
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
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// The group's name, for the owner's thread list.
    pub name: String,
    /// The named members' stable user ids.
    pub members: BTreeSet<String>,
    /// The one folder or repository the group's tasks run in (GR-6). None: answers only for
    /// everyone, the owner included (question Q118).
    pub folder: Option<String>,
    /// Thread created while this folder binding was active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
}

/// The one line an unknown group gets, once (GR-1).
pub const UNKNOWN_GROUP: &str = "I am not allowed in this group yet. The owner allows it on the primary with `ragon chat <messenger> group allow <group>`; until then I stay silent.";

/// The allowed groups and the unknown ones already told.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Groups {
    allowed: BTreeMap<String, Group>,
    told: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<PendingAudit>,
}

const MAX_STORE_BYTES: usize = 1 << 20;

/// How many unknown groups are remembered as told (red-team F4). The list lives in the owner's policy
/// file, so a stranger who tags the bot in thousands of groups must not grow it or make the hub
/// rewrite and sync the file for each one: past this many the bot stays silent in a new unknown group
/// and writes nothing, and the owner's changes (`group allow`) still fit and still work.
pub const TOLD_MAX: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PendingAudit {
    offset: u64,
    at: u64,
    change: String,
    chat: String,
    user: String,
}

fn invalid_store() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid group store or audit record")
}

pub(crate) fn private_file(path: &Path, options: &mut OpenOptions) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid_store());
    }
    Ok(file)
}

fn valid_chat(chat: &str) -> bool {
    if let Some(id) = crate::wecom::group_of(chat) { return crate::wecom::valid_id(id); }
    chat.split_once(':').is_some_and(|(messenger, id)| MESSENGERS.contains(&messenger) && valid_id(id))
}

fn valid_name(name: &str) -> bool {
    name.len() <= 1024 && !name.chars().any(char::is_control)
}

impl PendingAudit {
    fn valid(&self) -> bool {
        valid_chat(&self.chat) && match self.change.as_str() {
            "allow" | "disallow" => self.user.is_empty(),
            "folder-set" => valid_folder(&self.user),
            "folder-clear" => self.user.is_empty(),
            "member-add" | "member-remove" => valid_id(&self.user),
            _ => false,
        }
    }

    fn log(dir: &Path) -> io::Result<File> {
        private_file(&dir.join("group-admin.log"), OpenOptions::new().create(true).read(true).append(true))
    }

    fn finish(&self, mut file: File) -> io::Result<()> {
        let mut line = serde_json::to_vec(&json!({
            "at": self.at, "change": self.change, "chat": self.chat, "user": self.user,
        }))?;
        line.push(b'\n');
        file.seek(SeekFrom::Start(self.offset))?;
        let mut existing = Vec::new();
        (&mut file).take(line.len() as u64 + 1).read_to_end(&mut existing)?;
        if file.metadata()?.len() < self.offset || !line.starts_with(&existing) {
            return Err(invalid_store());
        }
        file.write_all(&line[existing.len()..])?;
        file.sync_all()
    }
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
    /// Reads `groups.json` for a reader; nothing is allowed when there is none, and nothing is
    /// allowed when it is unreadable or corrupt (fail closed). A writer uses `try_load`.
    pub fn load(dir: &Path) -> Groups {
        Groups::try_load(dir).unwrap_or_default()
    }

    /// Reads `groups.json`: an absent file is an empty store; an unreadable or corrupt one is an
    /// error, so a writer never overwrites what it could not read.
    ///
    /// # Errors
    /// The file exists and cannot be read or parsed.
    pub fn try_load(dir: &Path) -> std::io::Result<Groups> {
        let groups = Groups::read_store(dir)?;
        if groups.pending.is_some() {
            return Groups::locked(dir, |current| Ok(current.clone()));
        }
        Ok(groups)
    }

    fn read_store(dir: &Path) -> io::Result<Groups> {
        let file = match private_file(&path(dir), OpenOptions::new().read(true)) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Groups::default()),
            Err(err) => return Err(err),
        };
        let mut bytes = Vec::new();
        file.take(MAX_STORE_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_STORE_BYTES {
            return Err(invalid_store());
        }
        let mut groups: Groups = serde_json::from_slice(&bytes).map_err(|_| invalid_store())?;
        // Older files could list these messengers despite their one-to-one-only delivery.
        groups.allowed.retain(|chat, _| has_group_delivery(chat));
        groups.told.retain(|chat| has_group_delivery(chat));
        // A file an older build let grow is cut back, so the owner's changes always fit.
        if groups.told.len() > TOLD_MAX {
            groups.told = groups.told.iter().take(TOLD_MAX).cloned().collect();
        }
        if groups.allowed.iter().any(|(chat, group)| {
            !valid_chat(chat) || !valid_name(&group.name) || group.folder.as_deref().is_some_and(|p| !valid_folder(p)) || group.thread.as_deref().is_some_and(|id| !valid_id(id) || group.folder.is_none()) || group.members.iter().any(|id| !valid_id(id))
        }) || groups.told.iter().any(|chat| !valid_chat(chat) || groups.allowed.contains_key(chat))
            || groups.pending.as_ref().is_some_and(|record| !record.valid())
        {
            return Err(invalid_store());
        }
        Ok(groups)
    }

    /// Runs `f` on the groups as read under the store's lock, so every read-modify-write of
    /// `groups.json` (the hub's, the CLI's, the Admin UI's) is serialized across threads and
    /// processes. A corrupt store is an error and `f` does not run.
    ///
    /// # Errors
    /// The lock, the read or `f` fails.
    pub fn locked<T>(dir: &Path, f: impl FnOnce(&mut Groups) -> std::io::Result<T>) -> std::io::Result<T> {
        std::fs::create_dir_all(dir)?;
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        let lock = private_file(&dir.join("groups.lock"), &mut options)?;
        lock.lock()?;
        let mut groups = Groups::read_store(dir)?;
        if let Some(record) = groups.pending.take() {
            record.finish(PendingAudit::log(dir)?)?;
            groups.save(dir)?;
        }
        let result = f(&mut groups);
        let _ = lock.unlock();
        result
    }

    /// Saves the groups, mode 0600, atomically: a temporary file made exclusively beside the
    /// store, synced, then renamed over it, so a reader sees the old file or the new one.
    ///
    /// # Errors
    /// The file cannot be written.
    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > MAX_STORE_BYTES {
            return Err(invalid_store());
        }
        std::fs::create_dir_all(dir)?;
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let tmp = dir.join(format!("groups.json.{}.{}.tmp", std::process::id(), COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&tmp)?;
        let written = (|| {
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp, path(dir))
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        written?;
        #[cfg(unix)]
        File::open(dir)?.sync_all()?;
        Ok(())
    }

    /// Notes under the lock that an unknown group was told the owner's step; true the first time
    /// only, and only when the note was saved (a store that cannot be written or read says
    /// nothing, rather than repeating the line).
    pub fn tell_unknown(dir: &Path, chat: &str) -> bool {
        Groups::locked(dir, |groups| {
            if !groups.mark_told(chat) {
                return Ok(false);
            }
            groups.save(dir)?;
            Ok(true)
        })
        .unwrap_or(false)
    }

    /// Every allowed group, by chat key.
    pub fn allowed(&self) -> impl Iterator<Item = (&String, &Group)> {
        self.allowed.iter()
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
                group.thread = None;
                true
            }
            _ => false,
        }
    }

    /// Allows a group (its name is for the thread list); false when it already was.
    fn allow(&mut self, chat: &str, name: &str) -> bool {
        if !valid_chat(chat) || !valid_name(name) || self.allowed.contains_key(chat) {
            return false;
        }
        self.told.remove(chat);
        self.allowed.insert(chat.to_string(), Group { name: name.trim().to_string(), members: BTreeSet::new(), folder: None, thread: None });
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

    /// Notes that an unknown group was told the owner's step; true the first time only (GR-1), and
    /// never once `TOLD_MAX` groups are remembered: a flood of groups costs one line each up to that
    /// number and nothing after it (F4).
    pub fn mark_told(&mut self, chat: &str) -> bool {
        valid_chat(chat) && !self.is_allowed(chat) && self.told.len() < TOLD_MAX && self.told.insert(chat.to_string())
    }
}

/// The folder a group's thread was started in, kept beside the groups (`group-threads.json`): a
/// thread runs where it began, so a group whose folder changed starts a new thread instead of
/// carrying the old folder's tools into the new binding (GR-6).
pub fn bound_thread(dir: &Path, chat: &str, folder: &str, thread: &str) -> bool {
    Groups::load(dir).allowed.get(chat).is_some_and(|g| g.folder.as_deref() == Some(folder) && g.thread.as_deref() == Some(thread))
}

/// Records the new thread only while the requested folder is still bound.
pub fn bind_thread(dir: &Path, chat: &str, folder: &str, thread: &str) -> io::Result<()> {
    Groups::locked(dir, |groups| {
        let group = groups.allowed.get_mut(chat).ok_or_else(invalid_store)?;
        if group.folder.as_deref() != Some(folder) || !valid_id(thread) { return Err(invalid_store()); }
        group.thread = Some(thread.to_owned());
        groups.save(dir)
    })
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
    /// Commits the new policy and a pending audit record in one atomic replacement. Before
    /// any reader can use that policy, the log is synced and the pending record cleared.
    /// A retry uses the recorded offset to finish an interrupted append exactly once.
    ///
    /// # Errors
    /// The groups are corrupt or cannot be saved, or the log cannot be written.
    pub fn apply(dir: &Path, change: &Change<'_>) -> std::io::Result<bool> {
        Groups::locked(dir, |groups| {
            let (done, label, chat, user) = match *change {
                Change::Allow { chat, name } => (groups.allow(chat, name), "allow", chat, ""),
                Change::Disallow { chat } => (groups.disallow(chat), "disallow", chat, ""),
                Change::AddMember { chat, user } => (groups.add_member(chat, user), "member-add", chat, user.trim()),
                Change::RemoveMember { chat, user } => (groups.remove_member(chat, user), "member-remove", chat, user.trim()),
                Change::SetFolder { chat, folder } => (groups.set_folder(chat, Some(folder)), "folder-set", chat, folder.trim()),
                Change::ClearFolder { chat } => (groups.set_folder(chat, None), "folder-clear", chat, ""),
            };
            if done {
                let log = PendingAudit::log(dir)?;
                let record = PendingAudit {
                    offset: log.metadata()?.len(), at: crate::store::now_secs(),
                    change: label.to_owned(), chat: chat.to_owned(), user: user.to_owned(),
                };
                groups.pending = Some(record.clone());
                groups.save(dir)?;
                record.finish(log)?;
                groups.pending = None;
                groups.save(dir)?;
            }
            Ok(done)
        })
    }
}

/// The messengers a group belongs to (the prefix of a chat key).
pub const MESSENGERS: [&str; 4] = ["telegram", "discord", "matrix", "signal"];

/// The usage of the group commands.
pub const GROUP_USAGE: &str = "Usage: ragon chat <messenger> group allow <group> [name] | disallow <group> | list | members add <group> <user> | members remove <group> <user> | members list <group>";

/// Runs one `ragon chat <messenger> group ...` command (`words` are what follows `group`) against
/// the audited store: the one entry the CLI and the Admin UI's group controls share, so every
/// change takes the store's lock, writes its `group-admin.log` line and fails closed. Returns the
/// exit code and the line to show. The caller is the owner at this home's shell (the store is the
/// owner's private file) or the Admin UI's own gate; a stranger in a chat never reaches it.
pub fn run_command(dir: &Path, messenger: &str, words: &[String]) -> (i32, String) {
    let usage = || (2, GROUP_USAGE.to_string());
    if !MESSENGERS.contains(&messenger) {
        return usage();
    }
    let key = |group: &str| -> Option<String> {
        let id = group.strip_prefix(&format!("{messenger}:")).unwrap_or(group);
        valid_id(id).then(|| format!("{messenger}:{id}"))
    };
    let failed = |err: std::io::Error| (1, format!("The groups were not changed: {err}"));
    let args: Vec<&str> = words.iter().map(String::as_str).collect();
    let change = |change: &Change<'_>, done: &str, nothing: &str| match Groups::apply(dir, change) {
        Ok(true) => (0, done.to_string()),
        Ok(false) => (1, nothing.to_string()),
        Err(err) => failed(err),
    };
    match args.as_slice() {
        ["allow", group, name @ ..] => match key(group) {
            Some(chat) => change(&Change::Allow { chat: &chat, name: &name.join(" ") }, &format!("Allowed {chat}."), "That group is allowed already."),
            None => (2, "A group id has no spaces or control characters and is at most 128 long.".to_string()),
        },
        ["disallow", group] => match key(group) {
            Some(chat) => change(&Change::Disallow { chat: &chat }, &format!("Stopped answering in {chat}."), "That group is not allowed."),
            None => usage(),
        },
        ["list"] => match Groups::try_load(dir) {
            Ok(groups) => (0, groups.allowed.iter().filter(|(chat, _)| chat.starts_with(&format!("{messenger}:"))).map(|(chat, g)| format!("{chat} {}", g.name)).collect::<Vec<_>>().join("\n")),
            Err(err) => failed(err),
        },
        ["members", "add", group, user] => match key(group) {
            Some(chat) => change(&Change::AddMember { chat: &chat, user }, "Named.", "Not named: the group is not allowed, the id is not an id, or it is named already."),
            None => usage(),
        },
        ["members", "remove", group, user] => match key(group) {
            Some(chat) => change(&Change::RemoveMember { chat: &chat, user }, "Removed.", "That user is not named in the group."),
            None => usage(),
        },
        ["members", "list", group] => match (key(group), Groups::try_load(dir)) {
            (Some(chat), Ok(groups)) => (0, groups.group(&chat).map(|g| g.members.iter().cloned().collect::<Vec<_>>().join("\n")).unwrap_or_default()),
            (None, _) => usage(),
            (_, Err(err)) => failed(err),
        },
        _ => usage(),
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
        std::fs::write(dir.join("groups.json"), r#"{"told":[],"allowed":{"wechat:~g1":{"name":"x","members":["u"]},"kakao:g2":{"name":"y","members":[]},"wecom:~g3":{"name":"z","members":[]}}}"#).unwrap();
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

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-groups-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_corrupt_store_is_refused_not_overwritten_and_readers_allow_nothing() {
        let dir = scratch("corrupt");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("groups.json"), "{ not json").unwrap();
        assert!(Groups::try_load(&dir).is_err());
        assert!(!Groups::load(&dir).is_allowed("matrix:!a"));
        let err = Groups::apply(&dir, &Change::Allow { chat: "matrix:!a", name: "Room" }).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read_to_string(dir.join("groups.json")).unwrap(), "{ not json");
        assert!(!dir.join("group-admin.log").exists());
        assert!(!Groups::tell_unknown(&dir, "matrix:!b"));
        // A missing file is an empty store, not an error.
        let _ = std::fs::remove_file(dir.join("groups.json"));
        assert!(Groups::apply(&dir, &Change::Allow { chat: "matrix:!a", name: "Room" }).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_nested_policy_and_oversized_input_are_preserved() {
        let dir = scratch("schema");
        std::fs::create_dir_all(&dir).unwrap();
        let chat = "matrix:!a";
        for malformed in [
            json!({"allowed":{chat:null},"told":[]}),
            json!({"allowed":{chat:{"name":"Room","members":[42]}},"told":[]}),
            json!({"allowed":{chat:{"name":"Room","members":[]}},"told":{}}),
            json!({"allowed":{chat:{"name":"Room","members":["two words"]}},"told":[]}),
            json!({"allowed":{chat:{"name":true,"members":[]}},"told":[]}),
        ] {
            let bytes = serde_json::to_vec(&malformed).unwrap();
            std::fs::write(path(&dir), &bytes).unwrap();
            assert!(!Groups::load(&dir).is_allowed(chat));
            assert!(Groups::apply(&dir, &Change::Allow {chat:"matrix:!b", name:"B"}).is_err());
            assert_eq!(std::fs::read(path(&dir)).unwrap(), bytes);
            assert!(!dir.join("group-admin.log").exists());
        }
        let mut bytes = serde_json::to_vec(&json!({"allowed":{chat:{"name":"Room","members":[]}},"told":[]})).unwrap();
        bytes.resize(MAX_STORE_BYTES + 1, b' ');
        std::fs::write(path(&dir), &bytes).unwrap();
        assert!(Groups::try_load(&dir).is_err());
        assert!(!Groups::tell_unknown(&dir, "matrix:!b"));
        assert_eq!(std::fs::read(path(&dir)).unwrap(), bytes);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn interrupted_audit_is_recovered_before_policy_use_and_never_duplicated() {
        let dir = scratch("recover");
        let chat = "matrix:!a";
        let record = PendingAudit {
            offset: 0, at: 1, change: "allow".into(), chat: chat.into(), user: String::new(),
        };
        let mut groups = Groups::default();
        assert!(groups.allow(chat, "Room"));
        groups.pending = Some(record);
        groups.save(&dir).unwrap();
        let log = dir.join("group-admin.log");
        std::fs::create_dir(&log).unwrap();
        assert!(!Groups::load(&dir).is_allowed(chat));
        assert!(Groups::apply(&dir, &Change::AddMember {chat, user:"7"}).is_err());
        std::fs::remove_dir(&log).unwrap();
        std::fs::write(&log, b"{").unwrap(); // interruption during append
        assert!(Groups::try_load(&dir).unwrap().is_allowed(chat));
        let committed = std::fs::read_to_string(&log).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&committed).unwrap()["change"], "allow");
        groups.save(&dir).unwrap(); // interruption after log sync, before clearing pending
        assert!(!Groups::apply(&dir, &Change::Allow {chat, name:"Room"}).unwrap());
        assert_eq!(std::fs::read_to_string(&log).unwrap(), committed);
        assert!(Groups::read_store(&dir).unwrap().pending.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn policy_lock_and_audit_refuse_symlinks() {
        let dir = scratch("links");
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("other");
        let bytes = br#"{"allowed":{},"told":[]}"#;
        std::fs::write(&target, bytes).unwrap();
        for name in ["groups.json", "groups.lock", "group-admin.log"] {
            let _ = std::fs::remove_file(dir.join("groups.lock"));
            std::os::unix::fs::symlink(&target, dir.join(name)).unwrap();
            assert!(Groups::apply(&dir, &Change::Allow {chat:"matrix:!a", name:"Room"}).is_err());
            assert_eq!(std::fs::read(&target).unwrap(), bytes);
            std::fs::remove_file(dir.join(name)).unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_change_whose_audit_line_cannot_be_written_is_not_made() {
        let dir = scratch("nolog");
        std::fs::create_dir_all(dir.join("group-admin.log")).unwrap();
        assert!(Groups::apply(&dir, &Change::Allow { chat: "matrix:!a", name: "Room" }).is_err());
        assert!(!Groups::load(&dir).is_allowed("matrix:!a"));
        assert!(!dir.join("groups.json").exists());
        // The same for a revocation: the member stays until the record can be kept.
        std::fs::remove_dir_all(dir.join("group-admin.log")).unwrap();
        assert!(Groups::apply(&dir, &Change::Allow { chat: "matrix:!a", name: "Room" }).unwrap());
        assert!(Groups::apply(&dir, &Change::AddMember { chat: "matrix:!a", user: "7" }).unwrap());
        std::fs::remove_file(dir.join("group-admin.log")).unwrap();
        std::fs::create_dir_all(dir.join("group-admin.log")).unwrap();
        assert!(Groups::apply(&dir, &Change::RemoveMember { chat: "matrix:!a", user: "7" }).is_err());
        assert!(Groups::load(&dir).group("matrix:!a").unwrap().members.contains("7"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_modify_write_paths_are_serialized_and_the_file_is_replaced_atomically() {
        let dir = scratch("lock");
        assert!(Groups::apply(&dir, &Change::Allow { chat: "matrix:!a", name: "Room" }).unwrap());
        assert!(Groups::apply(&dir, &Change::AddMember { chat: "matrix:!a", user: "7" }).unwrap());
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let holder_dir = dir.clone();
        // A notice update that read the store with "7" still named and is slow to write.
        let holder = std::thread::spawn(move || {
            Groups::locked(&holder_dir, |groups| {
                held_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                groups.mark_told("matrix:!b");
                groups.save(&holder_dir)
            })
            .unwrap();
        });
        held_rx.recv().unwrap();
        let revoker_dir = dir.clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let revoker = std::thread::spawn(move || {
            let done = Groups::apply(&revoker_dir, &Change::RemoveMember { chat: "matrix:!a", user: "7" }).unwrap();
            done_tx.send(done).unwrap();
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(done_rx.try_recv().is_err(), "the revocation must wait for the update holding the lock");
        release_tx.send(()).unwrap();
        holder.join().unwrap();
        revoker.join().unwrap();
        assert!(done_rx.recv().unwrap());
        let groups = Groups::load(&dir);
        assert!(!groups.group("matrix:!a").unwrap().members.contains("7"), "a stale notice update restored a revoked member");
        assert!(groups.told.contains("matrix:!b"));
        let leftovers: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".tmp")).collect();
        assert!(leftovers.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_flood_of_unknown_groups_grows_the_store_to_a_bound_and_stops_rewriting_it() {
        let dir = scratch("flood");
        let told = (0..TOLD_MAX + 300).filter(|n| Groups::tell_unknown(&dir, &format!("matrix:!flood{n}"))).count();
        assert_eq!(told, TOLD_MAX, "one line per unknown group up to the bound, then silence");
        let before = (std::fs::read(path(&dir)).unwrap(), std::fs::metadata(path(&dir)).unwrap().modified().unwrap());
        assert!(before.0.len() < 32 * 1024, "{} bytes", before.0.len());
        for n in 0..50 {
            assert!(!Groups::tell_unknown(&dir, &format!("matrix:!later{n}")));
        }
        let after = (std::fs::read(path(&dir)).unwrap(), std::fs::metadata(path(&dir)).unwrap().modified().unwrap());
        assert!(before == after, "a full list is not rewritten per message");
        assert_eq!(Groups::load(&dir).told.len(), TOLD_MAX);
        // A group already told stays told, and a bounded list never un-tells it.
        assert!(!Groups::tell_unknown(&dir, "matrix:!flood0"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_owner_can_still_allow_and_name_after_a_flood() {
        let dir = scratch("allow-after-flood");
        for n in 0..TOLD_MAX + 300 {
            Groups::tell_unknown(&dir, &format!("matrix:!flood{n}"));
        }
        assert!(Groups::apply(&dir, &Change::Allow { chat: "matrix:!mine", name: "Mine" }).unwrap(), "allow works with a full list");
        assert!(Groups::apply(&dir, &Change::AddMember { chat: "matrix:!mine", user: "7" }).unwrap());
        // An allowed group that had been told leaves the list, so its slot is free again.
        assert!(Groups::apply(&dir, &Change::Allow { chat: "matrix:!flood1", name: "Told" }).unwrap());
        assert!(Groups::tell_unknown(&dir, "matrix:!after-allow"), "the slot of the allowed group is free");
        let groups = Groups::load(&dir);
        assert!(groups.is_allowed("matrix:!mine") && groups.is_allowed("matrix:!flood1"));
        assert_eq!(groups.role("matrix:!mine", "7", false), Role::Member);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_store_an_older_build_let_fill_is_cut_back_and_the_owner_can_still_allow() {
        let dir = scratch("legacy-flood");
        std::fs::create_dir_all(&dir).unwrap();
        let told: Vec<String> = (0..3000).map(|n| format!("matrix:!old{n}")).collect();
        std::fs::write(path(&dir), serde_json::to_vec(&json!({ "allowed": {}, "told": told })).unwrap()).unwrap();
        assert_eq!(Groups::load(&dir).told.len(), TOLD_MAX);
        assert!(Groups::apply(&dir, &Change::Allow { chat: "matrix:!mine", name: "Mine" }).unwrap());
        assert!(std::fs::read(path(&dir)).unwrap().len() < 32 * 1024, "the owner's write cut the list back");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn many_threads_changing_the_store_lose_no_update() {
        let dir = scratch("stress");
        let handles: Vec<_> = (0..8)
            .map(|n| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    for i in 0..10 {
                        assert!(Groups::apply(&dir, &Change::Allow { chat: &format!("matrix:!g{n}-{i}"), name: "R" }).unwrap());
                        Groups::tell_unknown(&dir, &format!("matrix:!u{n}-{i}"));
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        let groups = Groups::load(&dir);
        assert_eq!(groups.allowed.len(), 80);
        assert_eq!(groups.told.len(), 80);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_group_commands_use_the_audited_store_and_refuse_bad_input() {
        let dir = scratch("cmd");
        let words = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(run_command(&dir, "telegram", &words(&["allow", "-100", "Project", "room"])).0, 0);
        assert_eq!(run_command(&dir, "telegram", &words(&["allow", "-100"])).0, 1);
        assert_eq!(run_command(&dir, "telegram", &words(&["members", "add", "telegram:-100", "42"])).0, 0);
        assert!(Groups::load(&dir).group("telegram:-100").unwrap().members.contains("42"));
        assert_eq!(run_command(&dir, "telegram", &words(&["members", "list", "-100"])), (0, "42".to_string()));
        // Hostile input: a bad messenger, a group id with whitespace, an unknown verb, a bad user id.
        assert_eq!(run_command(&dir, "whatsapp", &words(&["allow", "x"])).0, 2);
        assert_eq!(run_command(&dir, "telegram", &words(&["allow", "a b"])).0, 2);
        assert_eq!(run_command(&dir, "telegram", &words(&["frobnicate"])).0, 2);
        assert_eq!(run_command(&dir, "telegram", &words(&["members", "add", "-100", "two words"])).0, 1);
        assert_eq!(Groups::load(&dir).allowed.len(), 1);
        assert_eq!(run_command(&dir, "telegram", &words(&["members", "remove", "-100", "42"])).0, 0);
        assert_eq!(run_command(&dir, "telegram", &words(&["disallow", "-100"])).0, 0);
        let log = std::fs::read_to_string(dir.join("group-admin.log")).unwrap();
        assert_eq!(log.lines().count(), 4);
        // A corrupt store makes every command fail closed.
        std::fs::write(dir.join("groups.json"), "garbage").unwrap();
        assert_eq!(run_command(&dir, "telegram", &words(&["allow", "-5"])).0, 1);
        assert_eq!(run_command(&dir, "telegram", &words(&["list"])).0, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
