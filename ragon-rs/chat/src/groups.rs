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
pub const UNKNOWN_GROUP: &str = "I am not allowed in this group yet. The owner allows it on the primary with `ragon chat <messenger> group allow <group>`; until then I stay silent.";

/// The group's allow-list and per-group roles.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Groups {
    allowed: BTreeMap<String, Group>,
    unreadable: bool,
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
        Self::read(dir).unwrap_or_else(|_| Groups { unreadable: true, ..Groups::default() })
    }

    fn read(dir: &Path) -> std::io::Result<Groups> {
        #[derive(serde::Deserialize)]
        struct Config {
            #[serde(default)]
            allowed: Value,
        }
        let Some(file) = crate::group_history::existing_file(&path(dir))? else {
            return Ok(Groups::default());
        };
        let config: Config = serde_json::from_reader(std::io::BufReader::new(file))?;
        let strings = |item: &Value, field: &str| -> BTreeSet<String> {
            item.get(field).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
        };
        let mut allowed = BTreeMap::new();
        if let Some(items) = config.allowed.as_object() {
            for (chat, item) in items {
                let name = item.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
                allowed.insert(chat.clone(), Group { name, members: strings(item, "members") });
            }
        }
        Ok(Groups { allowed, unreadable: false })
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
        crate::group_history::record(dir, None)?;
        let text = serde_json::to_string_pretty(&json!({ "allowed": allowed }))?;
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
    pub fn mark_told(&self, dir: &Path, chat: &str) -> bool {
        !self.unreadable && !self.is_allowed(chat) && chat.len() <= crate::group_history::MAX_CHAT_BYTES
            && crate::group_history::record(dir, Some(chat)).unwrap_or(false)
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
        let mut groups = Groups::read(dir)?;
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
    fn notices_outlive_the_old_cache_and_a_reload() {
        let scratch = Scratch::new("cap");
        let dir = scratch.0.clone();
        let groups = Groups::default();
        for i in 0..266 {
            assert!(groups.mark_told(&dir, &format!("telegram:-{i}")));
        }
        assert!(groups.mark_told(&dir, "telegram:-new"), "a NEW group after saturation is still told once (GR-1)");
        assert!(!groups.mark_told(&dir, "telegram:-new"));
        assert!(!groups.mark_told(&dir, "telegram:-0"), "a group told before turnover is not told again");
        groups.save(&dir).unwrap();
        assert!(std::fs::metadata(dir.join("groups.json")).unwrap().len() < 16 * 1024);
        let again = Groups::load(&dir);
        assert!(!again.mark_told(&dir, "telegram:-0"), "nor after a reload");
        assert!(!again.mark_told(&dir, "telegram:-new"));
        assert!(again.mark_told(&dir, "telegram:-other"), "a new group after the reload is told");
    }

    #[test]
    fn legacy_ids_survive_the_first_claim_turnover_admin_save_and_reload() {
        let scratch = Scratch::new("legacy");
        let dir = &scratch.0;
        let old: Vec<_> = (0..400).map(|i| format!("matrix:!legacy{i}")).collect();
        let config = json!({ "allowed": {}, "told": old, "extra": { "keep": true } });
        std::fs::write(path(dir), config.to_string()).unwrap();
        assert!(Groups::load(dir).mark_told(dir, "matrix:!first"));
        let compact: Value = serde_json::from_slice(&std::fs::read(path(dir)).unwrap()).unwrap();
        assert_eq!(compact, json!({ "allowed": {}, "extra": { "keep": true } }));
        for i in 0..300 {
            assert!(Groups::load(dir).mark_told(dir, &format!("matrix:!new{i}")));
        }
        assert!(Groups::apply(dir, &Change::Allow { chat: "matrix:!allowed", name: "Allowed" }).unwrap());
        for id in ["matrix:!legacy0", "matrix:!legacy399", "matrix:!first", "matrix:!new0"] {
            assert!(!Groups::load(dir).mark_told(dir, id), "duplicate notice for {id}");
        }
        assert!(Groups::load(dir).mark_told(dir, "matrix:!unseen"));
    }

    #[test]
    fn admin_save_first_imports_every_legacy_id() {
        let scratch = Scratch::new("admin-upgrade");
        let dir = &scratch.0;
        let old: Vec<_> = (0..300).map(|i| format!("matrix:!old{i}")).collect();
        std::fs::write(path(dir), json!({ "told": old }).to_string()).unwrap();
        assert!(Groups::apply(dir, &Change::Allow { chat: "matrix:!old0", name: "Room" }).unwrap());
        assert!(Groups::apply(dir, &Change::Disallow { chat: "matrix:!old0" }).unwrap());
        assert!(!Groups::load(dir).mark_told(dir, "matrix:!old0"));
        assert!(!Groups::load(dir).mark_told(dir, "matrix:!old1"));
    }

    #[test]
    fn cache_misses_use_the_index_without_accessing_the_old_log() {
        let scratch = Scratch::new("indexed");
        let dir = &scratch.0;
        let log = dir.join("groups-told.log");
        let mut lines = String::new();
        for i in 0..2000 {
            lines.push_str(&format!("\"telegram:-{i}\"\n"));
        }
        std::fs::write(&log, lines).unwrap();
        assert!(Groups::load(dir).mark_told(dir, "telegram:-fresh"));
        std::fs::remove_file(&log).unwrap();
        std::fs::create_dir(&log).unwrap();
        assert!(Groups::load(dir).mark_told(dir, "telegram:-new"), "a miss must use the index alone");
        for chat in ["telegram:-0", "telegram:-1999", "telegram:-fresh", "telegram:-new"] {
            assert!(!Groups::load(dir).mark_told(dir, chat));
        }
    }

    #[test]
    fn failed_import_preserves_both_sources_and_retries_before_sending() {
        let scratch = Scratch::new("retry-import");
        let dir = &scratch.0;
        let config = json!({ "told": ["telegram:-legacy"] }).to_string();
        std::fs::write(path(dir), &config).unwrap();
        let log = dir.join("groups-told.log");
        for bad in [b"\"telegram:-logged\"\ninvalid\n".to_vec(), vec![b'x'; 4096], b"\"partial\"".to_vec()] {
            std::fs::write(&log, &bad).unwrap();
            assert!(!Groups::load(dir).mark_told(dir, "telegram:-new"));
            assert!(Groups::apply(dir, &Change::Allow { chat: "telegram:-new", name: "" }).is_err());
            assert_eq!(std::fs::read_to_string(path(dir)).unwrap(), config);
            assert_eq!(std::fs::read(&log).unwrap(), bad);
        }
        std::fs::write(log, b"\"telegram:-logged\"\n").unwrap();
        assert!(!Groups::load(dir).mark_told(dir, "telegram:-logged"));
        assert!(!Groups::load(dir).mark_told(dir, "telegram:-legacy"));
        assert!(Groups::load(dir).mark_told(dir, "telegram:-new"));
    }

    #[test]
    fn independent_bridges_claim_the_same_first_notice_once() {
        let scratch = Scratch::new("competing");
        let dir = &scratch.0;
        let mut history = String::new();
        for i in 0..4096 {
            history.push_str(&format!("\"matrix:!seen{i}\"\n"));
        }
        std::fs::write(dir.join("groups-told.log"), history).unwrap();
        assert!(Groups::load(dir).mark_told(dir, "matrix:!seed"));
        let chats: Vec<_> = (0..16).map(|i| format!("matrix:!race{i}")).collect();
        let gate = std::sync::Barrier::new(8);
        let claims = std::thread::scope(|scope| {
            let callers: Vec<_> = (0..8).map(|_| scope.spawn(|| {
                let groups = Groups::load(dir);
                chats.iter().map(|chat| {
                    gate.wait();
                    groups.mark_told(dir, chat)
                }).collect::<Vec<_>>()
            })).collect();
            callers.into_iter().map(|t| t.join().unwrap()).collect::<Vec<_>>()
        });
        for (i, chat) in chats.iter().enumerate() {
            assert_eq!(claims.iter().filter(|caller| caller[i]).count(), 1, "claim count for {chat}");
            assert!(!Groups::load(dir).mark_told(dir, chat));
        }
    }

    #[test]
    fn unreadable_policy_or_unusable_index_does_not_send_a_notice() {
        let scratch = Scratch::new("damaged");
        let dir = &scratch.0;
        assert!(Groups::load(dir).mark_told(dir, "matrix:!first"));
        std::fs::write(path(dir), "{").unwrap();
        assert!(!Groups::load(dir).mark_told(dir, "matrix:!new"));
        std::fs::remove_file(path(dir)).unwrap();
        let db = dir.join("groups-told.sqlite");
        std::fs::write(&db, "invalid database").unwrap();
        assert!(!Groups::load(dir).mark_told(dir, "matrix:!new"));
    }

    #[cfg(unix)]
    #[test]
    fn unavailable_legacy_link_is_not_treated_as_an_empty_history() {
        let scratch = Scratch::new("linked-history");
        let dir = &scratch.0;
        let target = dir.join("old-history");
        std::os::unix::fs::symlink(&target, dir.join("groups-told.log")).unwrap();
        assert!(!Groups::load(dir).mark_told(dir, "matrix:!old"));
        assert!(!target.exists());
        std::fs::write(&target, b"\"matrix:!old\"\n").unwrap();
        assert!(!Groups::load(dir).mark_told(dir, "matrix:!old"));
        assert!(Groups::load(dir).mark_told(dir, "matrix:!new"));
    }

    #[cfg(unix)]
    #[test]
    fn interrupted_compaction_resumes_without_replacing_a_policy_link() {
        let scratch = Scratch::new("linked-policy");
        let dir = &scratch.0;
        let original = json!({ "allowed": {}, "told": ["matrix:!old"] }).to_string();
        let target = dir.join("old-config");
        std::fs::write(&target, &original).unwrap();
        std::os::unix::fs::symlink(&target, path(dir)).unwrap();
        assert!(!Groups::load(dir).mark_told(dir, "matrix:!new"));
        assert!(path(dir).is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), original);
        std::fs::remove_file(path(dir)).unwrap();
        std::fs::write(path(dir), &original).unwrap();
        assert!(!Groups::load(dir).mark_told(dir, "matrix:!old"));
        assert!(Groups::load(dir).mark_told(dir, "matrix:!new"));
        assert!(serde_json::from_slice::<Value>(&std::fs::read(path(dir)).unwrap()).unwrap().get("told").is_none());
    }

    #[test]
    fn an_unwritable_history_tells_no_group() {
        let scratch = Scratch::new("failclosed");
        let dir = scratch.0.clone();
        std::fs::create_dir(dir.join("groups-told.log")).unwrap();
        let groups = Groups::default();
        assert!(!groups.mark_told(&dir, "telegram:-1"), "fail closed: no durable record, no notice");
    }

    #[test]
    fn the_unknown_group_is_told_once_and_saved() {
        let scratch = Scratch::new("told");
        let dir = scratch.0.clone();
        let groups = Groups::load(&dir);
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
