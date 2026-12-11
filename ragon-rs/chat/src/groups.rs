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

use serde::Deserialize;
use serde::de::IgnoredAny;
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
    inline_history: bool,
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
        match crate::group_history::existing_policy(dir)? {
            Some(file) => Self::from_file(file),
            None => Ok(Self::default()),
        }
    }

    fn from_file(file: std::fs::File) -> std::io::Result<Groups> {
        fn present<'de, D: serde::Deserializer<'de>>(field: D) -> Result<bool, D::Error> {
            IgnoredAny::deserialize(field).map(|_| true)
        }
        #[derive(Deserialize)]
        struct Config {
            #[serde(default)]
            allowed: Value,
            #[serde(default, rename = "told", deserialize_with = "present")]
            inline_history: bool,
        }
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
        Ok(Groups { allowed, unreadable: false, inline_history: config.inline_history })
    }

    /// Saves the groups, mode 0600.
    ///
    /// # Errors
    /// The file cannot be written.
    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        Self::update(dir, false, |policy| {
            policy.allowed.clone_from(&self.allowed);
            Some(())
        }).map(|_| ())
    }

    // Keep policy edits and compaction serialized. A migration takes the policy lock itself,
    // so release it and re-apply the edit to the latest policy after the one migration attempt.
    fn update<T>(
        dir: &Path, revoking: bool, edit: impl Fn(&mut Self) -> Option<T>,
    ) -> std::io::Result<Option<(std::fs::File, T)>> {
        let mut migration = None;
        loop {
            let lock = crate::group_history::policy_lock(dir)?;
            let mut current = Self::read(dir)?;
            let Some(result) = edit(&mut current) else { return Ok(None) };
            if current.inline_history {
                match migration {
                    None => {
                        drop(lock);
                        migration = Some(crate::group_history::record(dir, None));
                        continue;
                    }
                    Some(status) if !revoking => {
                        status?;
                        return Err(std::io::Error::other("group notice history still needs migration"));
                    }
                    Some(_) => {}
                }
            }
            current.write_policy(dir)?;
            return Ok(Some((lock, result)));
        }
    }

    fn write_policy(&self, dir: &Path) -> std::io::Result<()> {
        let allowed: serde_json::Map<String, Value> = self
            .allowed
            .iter()
            .map(|(chat, group)| (chat.clone(), json!({ "name": group.name, "members": group.members })))
            .collect();
        crate::group_history::replace_config(dir, |out| {
            if self.inline_history {
                crate::group_history::replace_legacy_allowed(dir, out, &allowed)
            } else {
                serde_json::to_writer_pretty(out, &json!({ "allowed": allowed })).map_err(Into::into)
            }
        })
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
        let revoking = matches!(change, Change::Disallow { .. } | Change::RemoveMember { .. });
        let edit = |groups: &mut Groups| {
            let (done, label, chat, user) = match *change {
                Change::Allow { chat, name } => (groups.allow(chat, name), "allow", chat, ""),
                Change::Disallow { chat } => (groups.disallow(chat), "disallow", chat, ""),
                Change::AddMember { chat, user } => (groups.add_member(chat, user), "member-add", chat, user.trim()),
                Change::RemoveMember { chat, user } => (groups.remove_member(chat, user), "member-remove", chat, user.trim()),
            };
            done.then_some((label, chat, user))
        };
        // A no-op needs neither a state directory nor a lock file. Check real edits again
        // under the lock in case another bridge changed the policy in the meantime.
        if edit(&mut Self::read(dir)?).is_none() {
            return Ok(false);
        }
        if let Some((_lock, (label, chat, user))) = Self::update(dir, revoking, edit)? {
            log_change(dir, label, chat, user);
            return Ok(true);
        }
        Ok(false)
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
    use std::path::PathBuf;

    use super::*;

    fn path(dir: &Path) -> PathBuf {
        dir.join("groups.json")
    }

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
    fn current_policy_edits_do_not_open_the_notice_index() {
        let scratch = Scratch::new("policy-only");
        let dir = &scratch.0;
        let db = dir.join("groups-told.sqlite");
        let chat = "matrix:!room";
        let absent = dir.join("absent");
        assert!(!Groups::apply(&absent, &Change::Disallow { chat }).unwrap());
        assert!(!absent.exists());
        assert!(Groups::apply(dir, &Change::Allow { chat, name: "Room" }).unwrap());
        assert!(!db.exists());
        std::fs::write(&db, b"broken index").unwrap();
        assert!(Groups::apply(dir, &Change::AddMember { chat, user: "member" }).unwrap());
        assert!(Groups::apply(dir, &Change::RemoveMember { chat, user: "member" }).unwrap());
        assert_eq!(Groups::load(dir).role(chat, "member", false), Role::AnswersOnly);
        assert!(Groups::apply(dir, &Change::Disallow { chat }).unwrap());
        assert!(!Groups::load(dir).is_allowed(chat));
        assert!(!Groups::load(dir).mark_told(dir, chat));
        assert_eq!(std::fs::read(db).unwrap(), b"broken index");
    }

    #[test]
    fn both_revocations_take_effect_after_a_current_index_breaks() {
        let scratch = Scratch::new("revoke-current");
        let dir = &scratch.0;
        let chat = "matrix:!room";
        assert!(Groups::apply(dir, &Change::Allow { chat, name: "Room" }).unwrap());
        assert!(Groups::apply(dir, &Change::AddMember { chat, user: "member" }).unwrap());
        assert!(Groups::load(dir).mark_told(dir, "matrix:!unknown"));
        std::fs::write(dir.join("groups-told.sqlite"), b"broken index").unwrap();
        let removed = Groups::apply(dir, &Change::RemoveMember { chat, user: "member" });
        let role = Groups::load(dir).role(chat, "member", false);
        let revoked = Groups::apply(dir, &Change::Disallow { chat });
        assert!(matches!((removed, revoked), (Ok(true), Ok(true))));
        assert_eq!(role, Role::AnswersOnly);
        assert!(!Groups::load(dir).is_allowed(chat));
        assert!(!Groups::load(dir).mark_told(dir, chat));
    }

    #[test]
    fn revocations_preserve_inline_history_when_migration_fails() {
        let scratch = Scratch::new("revoke-legacy");
        let dir = &scratch.0;
        let chat = "matrix:!room";
        let told: Vec<_> = (0..400).map(|i| format!("matrix:!old{i}")).collect();
        let config = json!({"told": told, "allowed": {chat: {"members": ["member"]}}});
        // Put a large array and a scalar before the policy, and another field after it.
        let original = format!(r#"{{"told": {}, "version":17, "allow\u0065d": {}, "extra":true}}"#, config["told"], config["allowed"]);
        std::fs::write(path(dir), original).unwrap();
        let db = dir.join("groups-told.sqlite");
        std::fs::write(&db, b"broken index").unwrap();
        assert!(Groups::apply(dir, &Change::AddMember { chat, user: "other" }).is_err());
        assert_eq!(Groups::load(dir).role(chat, "other", false), Role::AnswersOnly);
        assert!(Groups::apply(dir, &Change::RemoveMember { chat, user: "member" }).unwrap());
        assert_eq!(Groups::load(dir).role(chat, "member", false), Role::AnswersOnly);
        assert!(Groups::apply(dir, &Change::Disallow { chat }).unwrap());
        assert!(!Groups::load(dir).is_allowed(chat));
        let saved: Value = serde_json::from_slice(&std::fs::read(path(dir)).unwrap()).unwrap();
        assert_eq!(saved["told"], config["told"]);
        assert!(!Groups::load(dir).mark_told(dir, "matrix:!new"));
        std::fs::remove_file(db).unwrap();
        assert!(!Groups::load(dir).mark_told(dir, "matrix:!old399"));
        assert!(Groups::load(dir).mark_told(dir, "matrix:!new"));
        assert!(!Groups::load(dir).is_allowed(chat));
    }

    #[test]
    fn malformed_inline_history_cannot_block_a_revoke_or_authorize_a_notice() {
        let scratch = Scratch::new("malformed-history");
        let dir = &scratch.0;
        let chat = "matrix:!room";
        let config = json!({"told":{"invalid":true}, "allowed": {chat: {}}});
        std::fs::write(path(dir), config.to_string()).unwrap();
        assert!(!Groups::apply(dir, &Change::Allow { chat, name: "same" }).unwrap());
        assert!(!dir.join("groups-told.sqlite").exists());
        assert!(Groups::apply(dir, &Change::Disallow { chat }).unwrap());
        assert!(!Groups::load(dir).is_allowed(chat));
        assert!(!Groups::load(dir).mark_told(dir, chat));
        let saved: Value = serde_json::from_slice(&std::fs::read(path(dir)).unwrap()).unwrap();
        assert_eq!(saved["told"], config["told"]);
    }

    #[cfg(unix)]
    #[test]
    fn policy_edits_refuse_linked_files_and_replace_the_regular_file_atomically() {
        let scratch = Scratch::new("policy-files");
        let dir = &scratch.0;
        let chat = "matrix:!room";
        let config = json!({"allowed": {chat: {}}}).to_string();
        // A current notice index can accept a claim without reopening the policy.
        assert!(Groups::load(dir).mark_told(dir, "matrix:!seed"));
        let other = dir.join("original");
        std::fs::write(&other, &config).unwrap();
        std::os::unix::fs::symlink(&other, path(dir)).unwrap();
        assert!(Groups::apply(dir, &Change::Disallow { chat }).is_err());
        let policy = Groups::load(dir);
        assert!(!policy.is_allowed(chat));
        assert!(!policy.mark_told(dir, "matrix:!unknown"));
        assert!(!dir.join("group-admin.log").exists());
        assert!(path(dir).is_symlink());
        assert_eq!(std::fs::read_to_string(&other).unwrap(), config);
        std::fs::remove_file(path(dir)).unwrap();
        std::fs::hard_link(&other, path(dir)).unwrap();
        let lock = dir.join("groups-policy.lock");
        std::os::unix::fs::symlink(&other, &lock).unwrap();
        assert!(Groups::apply(dir, &Change::Disallow { chat }).is_err());
        assert!(Groups::load(dir).is_allowed(chat));
        std::fs::remove_file(lock).unwrap();
        assert!(Groups::apply(dir, &Change::Disallow { chat }).unwrap());
        assert!(!Groups::load(dir).is_allowed(chat));
        assert_eq!(std::fs::read_to_string(other).unwrap(), config);
        assert!(Groups::load(dir).mark_told(dir, "matrix:!unknown"));
    }

    // Exercise both policy writers against a lock already held by a different opener.
    // The operation must leave the policy bytes alone and complete only after release.
    fn assert_policy_write_waits(dir: &Path, write: impl FnOnce() -> bool + Send) {
        use std::sync::mpsc;
        use std::time::Duration;

        let before = std::fs::read(path(dir)).unwrap();
        std::thread::scope(|scope| {
            let lock = crate::group_history::policy_lock(dir).unwrap();
            let (started, ready) = mpsc::sync_channel(0);
            let (finished, done) = mpsc::channel();
            let worker = scope.spawn(move || {
                started.send(()).unwrap();
                let result = write();
                finished.send(()).unwrap();
                result
            });
            ready.recv().unwrap();
            let pending = done.recv_timeout(Duration::from_millis(500));
            let during = std::fs::read(path(dir)).unwrap();
            drop(lock);
            assert!(worker.join().unwrap());
            assert_eq!(pending, Err(mpsc::RecvTimeoutError::Timeout));
            assert_eq!(during, before);
        });
    }

    #[test]
    fn revocation_waits_for_the_policy_lock() {
        let scratch = Scratch::new("revoke-lock");
        let dir = &scratch.0;
        let chat = "matrix:!room";
        assert!(Groups::apply(dir, &Change::Allow { chat, name: "Room" }).unwrap());
        assert_policy_write_waits(dir, || Groups::apply(dir, &Change::Disallow { chat }).unwrap());
        assert!(!Groups::load(dir).is_allowed(chat));
    }

    #[test]
    fn first_notice_compaction_waits_for_the_policy_lock() {
        let scratch = Scratch::new("compact-lock");
        let dir = &scratch.0;
        let config = json!({"allowed": {}, "told": ["matrix:!old"]});
        std::fs::write(path(dir), config.to_string()).unwrap();
        assert_policy_write_waits(dir, || Groups::load(dir).mark_told(dir, "matrix:!new"));
        let saved: Value = serde_json::from_slice(&std::fs::read(path(dir)).unwrap()).unwrap();
        assert!(saved.get("told").is_none());
        assert!(!Groups::load(dir).mark_told(dir, "matrix:!old"));
        assert!(!Groups::load(dir).mark_told(dir, "matrix:!new"));
    }

    #[test]
    fn notice_id_limit_counts_bytes_before_recording_a_claim() {
        let scratch = Scratch::new("id-limit");
        let dir = &scratch.0;
        let groups = Groups::default();
        let boundary = "é".repeat(256);
        let oversized = format!("{boundary}a");
        crate::group_history::record(dir, None).unwrap();
        let db = rusqlite::Connection::open(dir.join("groups-told.sqlite")).unwrap();
        let count = || db.query_row("SELECT count(*) FROM told", [], |row| row.get::<_, i64>(0)).unwrap();
        assert!(!groups.mark_told(dir, &oversized));
        assert_eq!(count(), 0);
        assert!(groups.mark_told(dir, &boundary));
        assert!(!Groups::load(dir).mark_told(dir, &boundary));
        assert_eq!(count(), 1);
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
    fn history_import_refuses_a_policy_link_installed_after_load() {
        let scratch = Scratch::new("import-policy-link");
        let dir = &scratch.0;
        let groups = Groups::load(dir);
        let target = dir.join("other-config");
        let config = json!({"allowed": {}}).to_string();
        std::fs::write(&target, &config).unwrap();
        std::os::unix::fs::symlink(&target, path(dir)).unwrap();
        assert!(!groups.mark_told(dir, "matrix:!new"));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), config);
        std::fs::remove_file(path(dir)).unwrap();
        assert!(Groups::load(dir).mark_told(dir, "matrix:!new"));
    }

    #[cfg(unix)]
    #[test]
    fn interrupted_compaction_resumes_without_replacing_a_policy_link() {
        let scratch = Scratch::new("linked-policy");
        let dir = &scratch.0;
        let original = json!({ "allowed": {}, "told": ["matrix:!old"] }).to_string();
        let target = dir.join("old-config");
        // Interrupt compaction after the index has committed the imported IDs (version 1).
        std::fs::write(path(dir), &original).unwrap();
        let lock = dir.join("groups-policy.lock");
        std::fs::create_dir(&lock).unwrap();
        assert!(!Groups::load(dir).mark_told(dir, "matrix:!new"));
        std::fs::remove_dir(lock).unwrap();
        std::fs::rename(path(dir), &target).unwrap();
        std::os::unix::fs::symlink(&target, path(dir)).unwrap();
        assert!(!Groups::load(dir).mark_told(dir, "matrix:!new"));
        assert!(crate::group_history::record(dir, Some("matrix:!new")).is_err());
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
