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

/// One allowed group.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// The group's name, for the owner's thread list.
    pub name: String,
    /// The named members' stable user ids.
    pub members: BTreeSet<String>,
    /// Where the named members' tasks run (GR-6); None: answers only, no files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<Folder>,
}

/// The one folder a group's tasks run in: the checkout `ragon web` made of a repository for this group.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Folder {
    /// The repository, `<organization>/<name>`.
    pub repo: String,
    /// The checkout's absolute path on this node.
    pub path: String,
}

impl Folder {
    fn valid(&self) -> bool {
        let path = Path::new(&self.path);
        valid_id(&self.repo)
            && self.path.len() <= 4096
            && !self.path.chars().any(char::is_control)
            && path.is_absolute()
            && path.parent().is_some()
            && !path.components().any(|part| matches!(part, std::path::Component::ParentDir))
    }
}

/// The one line an unknown group gets, once (GR-1). It names the command with the group's id: some
/// messengers show an id nowhere. An id a shell would read (a Matrix room's `!`) is quoted.
pub fn unknown_group(chat: &str) -> String {
    let (messenger, group) = chat.split_once(':').unwrap_or(("<messenger>", chat));
    let plain = group.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    let group = if plain { group.to_string() } else { format!("'{}'", group.replace('\'', "'\\''")) };
    format!("I am not allowed in this group yet. The owner allows it on the primary with `ragon chat {messenger} group allow {group}`; until then I stay silent.")
}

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
// Bound unknown-group notices so they cannot fill the owner's policy store.
const TOLD_MAX: usize = 256;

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
    chat.split_once(':').is_some_and(|(messenger, id)| match messenger {
        "wecom" => crate::wecom::group_of(chat).is_some_and(crate::wecom::valid_id),
        _ => MESSENGERS.contains(&messenger) && valid_id(id),
    })
}

fn valid_name(name: &str) -> bool {
    name.len() <= 1024 && !name.chars().any(char::is_control)
}

impl PendingAudit {
    fn valid(&self) -> bool {
        valid_chat(&self.chat) && match self.change.as_str() {
            "allow" | "disallow" | "folder-clear" => self.user.is_empty(),
            "member-add" | "member-remove" | "folder-set" => valid_id(&self.user),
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
        if groups.allowed.iter().any(|(chat, group)| {
            !valid_chat(chat) || !valid_name(&group.name) || group.members.iter().any(|id| !valid_id(id)) || group.folder.as_ref().is_some_and(|folder| !folder.valid())
        }) || groups.told.iter().any(|chat| !valid_chat(chat) || groups.allowed.contains_key(chat))
            || groups.pending.as_ref().is_some_and(|record| !record.valid())
        {
            return Err(invalid_store());
        }
        while groups.told.len() > TOLD_MAX {
            groups.told.pop_last();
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

    /// Whether the bot answers in `chat` (GR-1). Anything not listed is not allowed.
    pub fn is_allowed(&self, chat: &str) -> bool {
        self.allowed.contains_key(chat)
    }

    pub fn group(&self, chat: &str) -> Option<&Group> {
        self.allowed.get(chat)
    }

    /// Allows a group (its name is for the thread list); false when it already was.
    fn allow(&mut self, chat: &str, name: &str) -> bool {
        if !valid_chat(chat) || !valid_name(name) || self.allowed.contains_key(chat) {
            return false;
        }
        self.told.remove(chat);
        self.allowed.insert(chat.to_string(), Group { name: name.trim().to_string(), ..Group::default() });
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

    /// Where the group's tasks run, when the owner set it (GR-6).
    pub fn folder(&self, chat: &str) -> Option<&str> {
        self.allowed.get(chat)?.folder.as_ref().map(|folder| folder.path.as_str())
    }

    /// Sets the group's folder; false when the group is not allowed, has it already, or it is not
    /// an absolute path. A WeCom group has none: `ragon web` makes no checkout for one.
    fn set_folder(&mut self, chat: &str, folder: &Folder) -> bool {
        if !folder.valid() || chat.starts_with("wecom:") {
            return false;
        }
        let Some(group) = self.allowed.get_mut(chat).filter(|group| group.folder.as_ref() != Some(folder)) else { return false };
        group.folder = Some(folder.clone());
        true
    }

    fn clear_folder(&mut self, chat: &str) -> bool {
        self.allowed.get_mut(chat).is_some_and(|group| group.folder.take().is_some())
    }

    /// The role of `sender` in `chat` for one turn (GR-2, GR-10): `owner` is the adapter's own
    /// answer for the paired owner. Not allowed, or not named: answers only.
    pub fn role(&self, chat: &str, sender: &str, owner: bool) -> Role {
        match self.allowed.get(chat) {
            Some(group) if owner || group.members.contains(sender) => Role::Member,
            _ => Role::AnswersOnly,
        }
    }

    pub(crate) fn wecom_count(&self) -> usize {
        self.allowed.keys().filter(|chat| crate::wecom::group_of(chat).is_some()).count()
    }

    /// Removes every WeCom group through the same audit path as a manual removal.
    pub(crate) fn remove_wecom(dir: &Path) -> io::Result<()> {
        for chat in Self::try_load(dir)?.allowed.keys().filter(|chat| crate::wecom::group_of(chat).is_some()) {
            Self::apply(dir, &Change::Disallow { chat })?;
        }
        Ok(())
    }

    /// Notes that an unknown group was told the owner's step; true the first time only (GR-1).
    pub fn mark_told(&mut self, chat: &str) -> bool {
        self.told.len() < TOLD_MAX && valid_chat(chat) && !self.is_allowed(chat) && self.told.insert(chat.to_string())
    }
}

/// A change the owner makes to the groups (`group allow`, `group members add`, the Admin UI).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change<'a> {
    Allow { chat: &'a str, name: &'a str },
    Disallow { chat: &'a str },
    AddMember { chat: &'a str, user: &'a str },
    RemoveMember { chat: &'a str, user: &'a str },
    SetFolder { chat: &'a str, folder: &'a Folder },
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
                Change::SetFolder { chat, folder } => (groups.set_folder(chat, folder), "folder-set", chat, folder.repo.as_str()),
                Change::ClearFolder { chat } => (groups.clear_folder(chat), "folder-clear", chat, ""),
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
pub const MESSENGERS: [&str; 5] = ["telegram", "discord", "matrix", "signal", "wecom"];

/// The usage of the group commands.
pub const GROUP_USAGE: &str = "Usage: ragon chat <messenger> group allow <group> [name] | disallow <group> | list | members add <group> <user> | members remove <group> <user> | members list <group> | folder set <group> <organization>/<repository> | folder clear <group> | folder show <group> | history <group> [count] | log <group> [count]";

/// The key of `group` as the owner names it: its id, with or without the messenger's prefix.
fn group_key(messenger: &str, group: &str) -> Option<String> {
    let id = group.strip_prefix(&format!("{messenger}:")).unwrap_or(group);
    if messenger == "wecom" {
        let id = id.strip_prefix('~').unwrap_or(id);
        return crate::wecom::valid_id(id).then(|| crate::wecom::group_key(id));
    }
    valid_id(id).then(|| format!("{messenger}:{id}"))
}

/// Messengers whose servers read the messages: code never goes there (CHAT_REPOS §5.3, §9), and
/// `ragon web` refuses a repository's turn from them.
const NO_FOLDER: [&str; 3] = ["telegram", "discord", "wecom"];
const NO_FOLDER_LINE: &str = "A group on this messenger cannot have a folder: its servers read the messages, and Ragon sends no code there. Repository work happens in the app.";

/// Signal's groups are answered by `ragon signal`, with a store of its own (`ragon signal group`).
const SIGNAL_FOLDER_LINE: &str = "A Signal group cannot have a folder yet: `ragon signal group` manages those groups, and they get answers only.";

/// Why a group of `messenger` cannot have a folder, if it cannot.
fn no_folder(messenger: &str) -> Option<&'static str> {
    if messenger == "signal" { Some(SIGNAL_FOLDER_LINE) } else { NO_FOLDER.contains(&messenger).then_some(NO_FOLDER_LINE) }
}

/// `group folder set <group> <organization>/<repository>`: `ragon web` makes (or finds) this group's
/// checkout of the repository, and the group's tasks run there. A repository and never a path: the
/// web server's policy lets a messenger start work only in a checkout it made. `open` asks it for
/// `(repository, messenger, group id)` and gives the checkout's path.
pub async fn set_folder<F>(dir: &Path, messenger: &str, group: &str, repo: &str, open: impl FnOnce(serde_json::Value) -> F) -> (i32, String)
where
    F: Future<Output = Result<serde_json::Value, String>>,
{
    if let Some(line) = no_folder(messenger) {
        return (2, line.to_string());
    }
    let Some(chat) = group_key(messenger, group).filter(|_| MESSENGERS.contains(&messenger)) else { return (2, GROUP_USAGE.to_string()) };
    match Groups::try_load(dir) {
        Ok(groups) if !groups.is_allowed(&chat) => return (1, "That group is not allowed: allow it first with `group allow`.".to_string()),
        Ok(_) => {}
        Err(err) => return (1, format!("The groups were not changed: {err}")),
    }
    let id = chat.split_once(':').map_or("", |(_, id)| id);
    let answer = match open(json!({ "repo": repo, "bridge": messenger, "chat": id })).await {
        Ok(answer) => answer,
        Err(err) => return (1, format!("The folder was not set: {err}")),
    };
    let folder = Folder { repo: repo.to_string(), path: answer["cwd"].as_str().unwrap_or_default().to_string() };
    let read_only = if answer["read_only"] == true { " The repository is read-only here: tasks can read it, not change it." } else { "" };
    match Groups::apply(dir, &Change::SetFolder { chat: &chat, folder: &folder }) {
        Ok(true) => (0, format!("Tasks of the named members of {chat} now run in {}, a checkout of {repo}. Everyone in the group can read the answers and the changes.{read_only}", folder.path)),
        Ok(false) if Groups::load(dir).group(&chat).and_then(|group| group.folder.as_ref()) == Some(&folder) => (0, format!("{chat} has that folder already.{read_only}")),
        Ok(false) => (1, "The folder was not set: the group is no longer allowed, or Ragon's web server named no folder.".to_string()),
        Err(err) => (1, format!("The groups were not changed: {err}")),
    }
}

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
    let key = |group: &str| group_key(messenger, group);
    let failed = |err: std::io::Error| (1, format!("The groups were not changed: {err}"));
    let args: Vec<&str> = words.iter().map(String::as_str).collect();
    let change = |change: &Change<'_>, done: &str, nothing: &str| match Groups::apply(dir, change) {
        Ok(true) => (0, done.to_string()),
        Ok(false) => (1, nothing.to_string()),
        Err(err) => failed(err),
    };
    match args.as_slice() {
        ["allow", group, name @ ..] => match key(group) {
            Some(chat) if messenger == "matrix" && crate::matrix::is_direct(dir, chat.trim_start_matches("matrix:")) => {
                (1, "That room is a direct chat with Ragon, so it cannot be a group. Create another room and invite Ragon there.".to_string())
            }
            Some(chat) => change(&Change::Allow { chat: &chat, name: &name.join(" ") }, &format!("Allowed {chat}."), "That group is allowed already."),
            None => (2, "A group id has no spaces or control characters and is at most 128 long.".to_string()),
        },
        ["disallow" | "remove", group] => match key(group) {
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
        ["folder", ..] if no_folder(messenger).is_some() => (2, no_folder(messenger).unwrap_or_default().to_string()),
        ["folder", "clear", group] => match key(group) {
            Some(chat) => change(&Change::ClearFolder { chat: &chat }, &format!("{chat} has no folder now: its named members get answers only. The checkout and its files stay."), "That group has no folder."),
            None => usage(),
        },
        ["folder", "show", group] => match (key(group), Groups::try_load(dir)) {
            (Some(chat), Ok(groups)) => match groups.group(&chat) {
                None => (1, "That group is not allowed.".to_string()),
                Some(Group { folder: Some(folder), .. }) => (0, format!("{} {}", folder.repo, folder.path)),
                Some(_) => (0, format!("{chat} has no folder: its named members get answers only.")),
            },
            (None, _) => usage(),
            (_, Err(err)) => failed(err),
        },
        ["history" | "log", group, count @ ..] => {
            let count = match count {
                [] => Some(crate::grouplog::SHOWN),
                [count] => ragon_web_server::ascii_uint::<usize>(count).filter(|n| (1..=crate::grouplog::SHOWN_MAX).contains(n)),
                _ => None,
            };
            let (Some(chat), Some(count)) = (key(group), count) else { return usage() };
            let rows = if args[0] == "history" {
                crate::grouplog::history(dir, &chat, count, crate::store::now_secs())
            } else {
                crate::grouplog::admin_log(dir, &chat, count)
            };
            match rows {
                Ok(rows) if rows.is_empty() => (0, format!("Nothing is recorded for {chat}.")),
                Ok(rows) => (0, rows.iter().map(crate::grouplog::line).collect::<Vec<_>>().join("\n")),
                Err(err) => (1, format!("The records could not be read: {err}")),
            }
        }
        _ => usage(),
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
        if new_group && self.groups.get(chat).is_some_and(VecDeque::is_empty) {
            self.groups.remove(chat);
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
        if let Some(window) = self.users.get_mut(&user) {
            if let Some(at) = window.iter().rposition(|at| *at == now) {
                window.remove(at);
            }
            if window.is_empty() {
                self.users.remove(&user);
            }
        }
        if let Some(window) = self.groups.get_mut(chat) {
            if let Some(at) = window.iter().rposition(|at| *at == now) {
                window.remove(at);
            }
            if window.is_empty() {
                self.groups.remove(chat);
            }
        }
    }
}

/// The one line a user over the limit gets, once an hour (GR-11).
pub const USER_OVER_LIMIT: &str = "That is more questions than I can answer for one person this hour: ask again a little later.";
/// The one line a group over the limit gets, once an hour (GR-11).
pub const GROUP_OVER_LIMIT: &str = "This group has used its questions for this hour: ask again a little later.";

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
    fn unknown_group_notices_stop_writing_after_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        for n in 0..TOLD_MAX {
            assert!(Groups::tell_unknown(dir, &format!("matrix:!room{n}")));
        }
        let before = std::fs::read(path(dir)).unwrap();
        for n in TOLD_MAX..TOLD_MAX + 3 {
            assert!(!Groups::tell_unknown(dir, &format!("matrix:!room{n}")));
        }
        assert_eq!(std::fs::read(path(dir)).unwrap(), before);
        assert!(Groups::apply(dir, &Change::Allow { chat: "matrix:!room0", name: "Room" }).unwrap());
        assert!(Groups::tell_unknown(dir, "matrix:!another"));
    }

    #[test]
    fn an_older_group_store_trims_excess_notices_on_read() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let mut old = Groups::default();
        old.told.extend((0..TOLD_MAX + 3).map(|n| format!("matrix:!room{n}")));
        old.save(dir).unwrap();
        assert_eq!(Groups::load(dir).told.len(), TOLD_MAX);
        assert!(Groups::apply(dir, &Change::Allow { chat: "matrix:!new", name: "Room" }).unwrap());
        assert!(Groups::load(dir).is_allowed("matrix:!new"));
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
    fn wechat_and_kakao_groups_are_never_allowed_even_from_a_hand_edited_file() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        for chat in ["wechat:~g1", "wechat:g1", "kakao:g1", "kakao:~g1"] {
            assert!(!Groups::apply(dir, &Change::Allow { chat, name: "x" }).unwrap(), "{chat}");
            assert!(!Groups::tell_unknown(dir, chat), "no line is said in {chat}");
            std::fs::write(path(dir), json!({"allowed":{chat:{"name":"x","members":["u"]}},"told":[]}).to_string()).unwrap();
            let groups = Groups::load(dir);
            assert!(!groups.is_allowed(chat) && groups.group(chat).is_none(), "a hand-edited entry is not an allowance: {chat}");
            assert_eq!(groups.role(chat, "u", true), Role::AnswersOnly);
            std::fs::remove_file(path(dir)).unwrap();
        }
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

    #[test]
    fn the_history_and_the_log_are_read_with_a_command() {
        let dir = std::env::temp_dir().join(format!("ragon-groups-records-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let run = |text: &str| run_command(&dir, "telegram", &text.split_whitespace().map(str::to_string).collect::<Vec<_>>());
        assert_eq!(run("history -100"), (0, "Nothing is recorded for telegram:-100.".to_string()));
        assert_eq!(run("allow -100 Room").0, 0);
        let now = crate::store::now_secs();
        crate::grouplog::record(&dir, now, "telegram:-100", "42", "member", crate::grouplog::Way::In, "what is new?");
        crate::grouplog::record(&dir, now, "telegram:-100", "42", "member", crate::grouplog::Way::Out, "nothing");
        crate::grouplog::refusal(&dir, now, "telegram:-100", "9", "not-a-member");
        let (code, shown) = run("history telegram:-100");
        assert_eq!(code, 0);
        let lines: Vec<&str> = shown.lines().collect();
        assert!(lines.len() == 2 && lines[0].ends_with("member 42: what is new?") && lines[1].ends_with("answer to 42: nothing"), "{shown}");
        assert_eq!(run("history -100 1").1.lines().count(), 1);
        let (code, log) = run("log -100");
        assert!(code == 0 && log.lines().count() == 2 && log.contains("allow") && log.ends_with("refusal not-a-member 9"), "{log}");
        for bad in ["history", "log", "history -100 0", "history -100 1001", "log -100 x", "log -100 5 6"] {
            assert_eq!(run(bad).0, 2, "{bad}");
        }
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
