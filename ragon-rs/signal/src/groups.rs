//! Signal groups through the owner's own linked account (specs/DREAMFERENCE_RAGON_MESSENGER_GROUPS.md
//! GR7, §6.1).
//!
//! # The risk the owner accepted (§6.1, Q121), which this module's rules are built around
//!
//! A linked device receives **every** message of **every** group of the owner's account: Signal has
//! no per-group or mention-only filter on that side. So the bridge reads all of them, and the only
//! protection is what it does next: a message of a group the owner has not allowed, or one that is
//! not a tag, is dropped here, before anything is stored, logged, counted or forwarded (`decide`
//! returns `Decision::Drop` and the caller keeps nothing of the text). The bot also speaks as the
//! owner, so every answer carries the fixed `PREFIX`, and a message that starts with it is never a
//! question (no answer loop). `NOTICE` is the owner-facing statement of all this, shown with a typed
//! `yes` before `group allow`, and the Signal docs page carries the same words.
//!
//! Everything fails closed: a dedicated-number bridge never reads groups; a missing own account id,
//! an empty group id, a stale or repeated message, an unreadable `groups.json`, an untagged message
//! and (while `[features] messenger_groups` is off, or `ragon web` has not said that it is on) a tag
//! of anyone but the owner and the members the owner named are dropped. While it is on, such a tag
//! gets an answer on a link that `ragon web` holds to the answers-only profile (`strangers`).
//!
//! The state is `groups.json` in the bridge's state folder, read again for every group message so
//! `group disallow` holds from the next one. Group ids and user ids only ever reach the admin log,
//! never message text.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;

use serde_json::Value;
use serde_json::json;

use crate::envelope::GroupMessage;
use crate::gate::STALE_MS;
use crate::state::write_private;

/// The fixed start of every answer the bridge writes into a group.
pub const PREFIX: &str = "Ragon: ";

/// The §6.1 statement `group allow` prints before it asks (GR-S1); a file so the docs page and its
/// test can hold the same words.
pub const NOTICE: &str = include_str!("../notice/group-risk.txt");

/// The question `group allow` asks after `NOTICE`.
pub const CONFIRM_QUESTION: &str = "Type yes to allow this Signal group: ";

/// How many sent timestamps per group are remembered to recognise a quote of the bridge's answer.
const SENT_KEEP: usize = 200;
/// How many handled message timestamps are remembered, to drop a message Signal delivers twice.
const SEEN_KEEP: usize = 1000;

/// One allowed group.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    /// The named members' account ids.
    pub members: BTreeSet<String>,
}

/// The allowed groups. Anything not listed is not allowed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Groups {
    allowed: BTreeMap<String, Group>,
}

/// A change the owner makes (`ragon signal group …`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change<'a> {
    Allow { group: &'a str, name: &'a str },
    Disallow { group: &'a str },
    AddMember { group: &'a str, user: &'a str },
    RemoveMember { group: &'a str, user: &'a str },
}

/// A signal-cli group id (base64) or an account id: no space, no control character.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.chars().all(|c| c.is_ascii_alphanumeric() || "+/=_-:.".contains(c))
}

const POLICY_BYTES: usize = 1024 * 1024;

fn policy_file(path: &Path, options: &mut std::fs::OpenOptions) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() { return Err(std::io::Error::other("expected regular group state file")); }
    Ok(file)
}

impl Groups {
    /// Reads `groups.json`. A missing or unreadable file allows nothing.
    pub fn load(dir: &Path) -> Groups {
        Self::read(dir).unwrap_or_default()
    }

    fn read(dir: &Path) -> std::io::Result<Groups> {
        use std::io::Read;
        let file = match policy_file(&dir.join("groups.json"), std::fs::OpenOptions::new().read(true)) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Groups::default()),
            Err(e) => return Err(e),
        };
        let invalid = || std::io::Error::other("invalid Signal group policy");
        let mut bytes = Vec::new();
        file.take(POLICY_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > POLICY_BYTES { return Err(invalid()); }
        let value: Value = serde_json::from_slice(&bytes)?;
        let mut allowed = BTreeMap::new();
        for (id, item) in value["allowed"].as_object().ok_or_else(invalid)? {
            if !valid_id(id) { return Err(invalid()); }
            let name = item["name"].as_str().ok_or_else(invalid)?.to_owned();
            let members = item["members"].as_array().ok_or_else(invalid)?.iter()
                .map(|v| v.as_str().filter(|s| valid_id(s)).map(str::to_owned).ok_or_else(invalid)).collect::<Result<_, _>>()?;
            allowed.insert(id.clone(), Group { name, members });
        }
        Ok(Groups { allowed })
    }

    fn save(&self, dir: &Path) -> std::io::Result<()> {
        let allowed: serde_json::Map<String, Value> = self.allowed.iter().map(|(id, g)| (id.clone(), json!({ "name": g.name, "members": g.members }))).collect();
        let bytes = serde_json::to_vec_pretty(&json!({ "allowed": allowed }))?;
        if bytes.len() > POLICY_BYTES { return Err(std::io::Error::other("Signal group policy too large")); }
        write_private(&dir.join("groups.json"), &bytes)
    }

    pub fn is_allowed(&self, group: &str) -> bool {
        self.allowed.contains_key(group)
    }

    pub fn group(&self, group: &str) -> Option<&Group> {
        self.allowed.get(group)
    }

    pub fn list(&self) -> impl Iterator<Item = (&String, &Group)> {
        self.allowed.iter()
    }

    /// Makes one change: read, change, save, one `group-admin.log` line. False, nothing written,
    /// when it was no change (already allowed, unknown group, not named, not an id).
    ///
    /// # Errors
    /// The groups cannot be saved.
    pub fn apply(dir: &Path, change: &Change<'_>) -> std::io::Result<bool> {
        std::fs::create_dir_all(dir)?;
        let _lock = lock_group_files(dir)?;
        let mut groups = Groups::read(dir)?;
        let (done, label, group, user) = match *change {
            Change::Allow { group, name } => {
                let fresh = valid_id(group) && !groups.allowed.contains_key(group);
                if fresh {
                    groups.allowed.insert(group.to_string(), Group { name: name.trim().chars().filter(|c| !c.is_control()).take(80).collect(), members: BTreeSet::new() });
                }
                (fresh, "allow", group, "")
            }
            Change::Disallow { group } => (groups.allowed.remove(group).is_some(), "disallow", group, ""),
            Change::AddMember { group, user } => (valid_id(user) && groups.allowed.get_mut(group).is_some_and(|g| g.members.insert(user.to_string())), "member-add", group, user),
            Change::RemoveMember { group, user } => (groups.allowed.get_mut(group).is_some_and(|g| g.members.remove(user)), "member-remove", group, user),
        };
        if done {
            groups.save(dir)?;
            log_change(dir, label, group, user);
        }
        Ok(done)
    }
}

/// One line per change in `group-admin.log`: the change, the group id and the user id, never text.
fn log_change(dir: &Path, change: &str, group: &str, user: &str) {
    log_line(dir, json!({ "change": change, "group": group, "user": user }));
}

const ADMIN_LOG: &str = "group-admin.log";
const ADMIN_RECORD_BYTES: u64 = 4096;
const DAY_SECS: u64 = 24 * 60 * 60;
const ADMIN_KEEP_SECS: u64 = 30 * DAY_SECS;

fn lock_group_files(dir: &Path) -> io::Result<std::fs::File> {
    let lock = policy_file(&dir.join("groups.lock"), OpenOptions::new().create(true).truncate(false).read(true).write(true))?;
    lock.lock()?;
    Ok(lock)
}

// Both callers hold groups.lock so an append cannot race with a retention replacement.
fn log_line(dir: &Path, mut line: Value) {
    line["at"] = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0).into();
    if let Ok(mut file) = policy_file(&dir.join(ADMIN_LOG), OpenOptions::new().create(true).append(true)) {
        let _ = writeln!(file, "{line}");
    }
}

pub(crate) fn read_admin_log(
    dir: &Path,
    mut visit: impl FnMut(Option<Value>, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let file = match policy_file(&dir.join(ADMIN_LOG), OpenOptions::new().read(true)) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut reader = BufReader::new(file);
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        if (&mut reader).take(ADMIN_RECORD_BYTES).read_until(b'\n', &mut bytes)? == 0 {
            return Ok(());
        }
        if bytes.len() as u64 == ADMIN_RECORD_BYTES && bytes.last() != Some(&b'\n') {
            reader.skip_until(b'\n')?;
            visit(None, &[])?;
        } else {
            visit(serde_json::from_slice(&bytes).ok(), &bytes)?;
        }
    }
}

fn purge_admin_log(dir: &Path, now: u64) -> io::Result<()> {
    let path = dir.join(ADMIN_LOG);
    match std::fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    }
    let _lock = lock_group_files(dir)?;
    let tmp = dir.join(format!(".group-admin-{:032x}.tmp", rand::random::<u128>()));
    let file = policy_file(&tmp, OpenOptions::new().write(true).create_new(true))?;
    let result = (|| {
        let mut out = BufWriter::new(file);
        let mut changed = false;
        read_admin_log(dir, |row, bytes| {
            let at = row.and_then(|row| row["at"].as_u64());
            if at.is_some_and(|at| now.saturating_sub(at) <= ADMIN_KEEP_SECS) {
                out.write_all(bytes)?;
            } else {
                changed = true;
            }
            Ok(())
        })?;
        if changed {
            let file = out.into_inner().map_err(io::IntoInnerError::into_error)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp, &path)?;
        }
        Ok(changed)
    })();
    if !matches!(result, Ok(true)) {
        let _ = std::fs::remove_file(tmp);
    }
    result.map(|_| ())
}

/// Removes expired administration records on startup and daily, retrying failures after a minute.
#[derive(Default)]
pub(crate) struct AdminRetention {
    next: u64,
}

impl AdminRetention {
    pub(crate) fn tick(&mut self, dir: &Path, now: u64) {
        if now >= self.next {
            let delay = match purge_admin_log(dir, now) {
                Ok(()) => DAY_SECS,
                Err(err) => {
                    eprintln!("ragon signal: could not purge the group administration log: {err}");
                    60
                }
            };
            self.next = now.saturating_add(delay);
        }
    }
}

/// One line per refusal of a tag in an allowed group (GR-14, GR-15): the kind, the group id, the
/// sender's id and role (`answers-only` or `member`), never text. A request with no verified sender
/// is written with a null id and the role `unverified`.
pub fn log_refusal(dir: &Path, kind: &str, group: &str, user: Option<&str>, role: &str) {
    if let Ok(_lock) = lock_group_files(dir) {
        log_line(dir, json!({ "change": "refusal", "kind": kind, "group": group, "user": user, "role": role }));
    }
}

/// What a turn may do for the person who sent it (one role per turn).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The owner or a member the owner named.
    Member,
    /// Anyone else: answers only (GR-9), on a link held to the server's profile.
    AnswersOnly,
}

/// Why a message was dropped. Only the reason is ever noted (a counter, never the text).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drop {
    /// Not a linked bridge: a dedicated number is in no group of the owner's.
    NotLinked,
    /// The account's own id is not known, so no mention or owner can be told.
    OwnAccountUnknown,
    /// The group is not allowed (or the envelope named none).
    NotAllowed,
    /// Older than a day, or one Signal delivered before.
    StaleOrRepeated,
    /// Starts with the answer prefix: the bridge's own words, never a question.
    OwnAnswer,
    /// Allowed, but not a tag.
    NotTagged,
    /// A tag from someone who is not the owner or a named member, while such tags get no answer.
    StrangersOff,
    /// No sender id: no role can be told.
    UnknownSender,
    /// Nothing to ask.
    Empty,
}

/// What the bridge does with one group message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Drop(Drop),
    Turn { group: String, name: String, sender: String, role: Role, text: String },
}

/// What the bridge has sent into groups (the timestamps signal-cli returned), so a quote of one of
/// its answers is a tag, and the timestamps already handled.
#[derive(Debug, Default)]
pub struct Memory {
    sent: HashMap<String, VecDeque<u64>>,
    seen: VecDeque<(String, u64)>,
}

impl Memory {
    pub fn note_sent(&mut self, group: &str, timestamp: u64) {
        if self.sent.len() >= 256 && !self.sent.contains_key(group) { return; }
        let list = self.sent.entry(group.to_string()).or_default();
        list.push_back(timestamp);
        while list.len() > SENT_KEEP {
            list.pop_front();
        }
    }

    fn was_sent(&self, group: &str, timestamp: u64) -> bool {
        self.sent.get(group).is_some_and(|l| l.contains(&timestamp))
    }

    /// True the first time a sender's message of this timestamp is seen (two senders may share a
    /// millisecond). Kept in memory only.
    fn first_sight(&mut self, sender: &str, timestamp: u64) -> bool {
        if self.seen.iter().any(|(s, t)| *t == timestamp && s == sender) {
            return false;
        }
        self.seen.push_back((sender.to_string(), timestamp));
        while self.seen.len() > SEEN_KEEP {
            self.seen.pop_front();
        }
        true
    }
}

/// The account the bridge is a linked device of.
#[derive(Clone, Copy, Debug, Default)]
pub struct Own<'a> {
    pub uuid: Option<&'a str>,
    pub number: Option<&'a str>,
}

/// Decides what to do with one group message. `sender` is the envelope's source account id and
/// `timestamp` the envelope's; `strangers`: whether others than the owner and the named members get
/// answers. Pure: it reads the allow list it is given and the memory, and the
/// caller keeps nothing of a dropped message.
pub fn decide(groups: &Groups, memory: &mut Memory, linked: bool, strangers: bool, own: Own<'_>, sender: Option<&str>, timestamp: u64, now_ms: u64, message: &GroupMessage) -> Decision {
    if !linked {
        return Decision::Drop(Drop::NotLinked);
    }
    let Some(own_uuid) = own.uuid.filter(|u| !u.is_empty()) else {
        return Decision::Drop(Drop::OwnAccountUnknown);
    };
    // The allow list first: a group the owner has not allowed is dropped before anything else is
    // looked at, and before its message is remembered even as a timestamp.
    let Some(group) = groups.group(&message.group_id).filter(|_| valid_id(&message.group_id)) else {
        return Decision::Drop(Drop::NotAllowed);
    };
    let Some(sender) = sender.filter(|s| valid_id(s)) else {
        return Decision::Drop(Drop::UnknownSender);
    };
    if now_ms.saturating_sub(timestamp) > STALE_MS {
        return Decision::Drop(Drop::StaleOrRepeated);
    }
    if message.text.starts_with(PREFIX.trim_end()) {
        return Decision::Drop(Drop::OwnAnswer);
    }
    let ours = |id: &str| id == own_uuid || own.number == Some(id);
    let mentioned = message.mentions.iter().any(|m| ours(m));
    let quoted = message.quote_author.as_deref().is_some_and(ours)
        && message.quote_timestamp.is_some_and(|t| memory.was_sent(&message.group_id, t));
    if !(mentioned || quoted) {
        return Decision::Drop(Drop::NotTagged);
    }
    if message.text.is_empty() {
        return Decision::Drop(Drop::Empty);
    }
    let role = if sender == own_uuid || group.members.contains(sender) { Role::Member } else { Role::AnswersOnly };
    if role == Role::AnswersOnly && !strangers {
        return Decision::Drop(Drop::StrangersOff);
    }
    if !memory.first_sight(sender, timestamp) {
        return Decision::Drop(Drop::StaleOrRepeated);
    }
    Decision::Turn { group: message.group_id.clone(), name: group.name.clone(), sender: sender.to_string(), role, text: message.text.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    fn dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-signal-groups-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn own() -> Own<'static> {
        Own { uuid: Some("aci-owner"), number: Some("+15550000") }
    }

    fn allowed(group: &str) -> Groups {
        let mut groups = Groups::default();
        groups.allowed.insert(group.to_string(), Group { name: "Team".to_string(), members: ["aci-friend".to_string()].into() });
        groups
    }

    fn tag(group: &str, text: &str) -> GroupMessage {
        GroupMessage { group_id: group.to_string(), text: text.to_string(), mentions: vec!["aci-owner".to_string()], ..GroupMessage::default() }
    }

    fn run(groups: &Groups, memory: &mut Memory, sender: &str, ts: u64, message: &GroupMessage) -> Decision {
        decide(groups, memory, true, false, own(), Some(sender), ts, NOW, message)
    }

    #[test]
    fn oversized_policy_grants_nothing_and_a_change_preserves_it() {
        let dir = dir("oversize-policy");
        Groups::apply(&dir, &Change::Allow { group:"g1", name:"Group" }).unwrap();
        let path = dir.join("groups.json");
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.resize(POLICY_BYTES + 1, b' ');
        std::fs::write(&path, &bytes).unwrap();
        assert!(!Groups::load(&dir).is_allowed("g1"));
        assert!(Groups::apply(&dir, &Change::Allow { group:"g2", name:"Group" }).is_err());
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn policy_links_grant_nothing_and_staging_leaves_other_files_alone() {
        let dir = dir("linked-policy");
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("other");
        std::fs::write(&target, b"private").unwrap();
        std::os::unix::fs::symlink(&target, dir.join(format!(".groups.json.{}",std::process::id()))).unwrap();
        Groups::apply(&dir, &Change::Allow { group:"g1", name:"Group" }).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"private");
        let path = dir.join("groups.json");
        std::fs::rename(&path, &target).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(!Groups::load(&dir).is_allowed("g1"));
        assert!(Groups::apply(&dir, &Change::Disallow { group:"g1" }).is_err());
        assert!(path.is_symlink());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_allowed_group_tag_from_the_owner_or_a_named_member_is_a_turn() {
        let groups = allowed("g1");
        let mut memory = Memory::default();
        let Decision::Turn { role, text, .. } = run(&groups, &mut memory, "aci-owner", NOW - 1, &tag("g1", "what is 2+2")) else { panic!() };
        assert_eq!((role, text.as_str()), (Role::Member, "what is 2+2"));
        let Decision::Turn { role, sender, .. } = run(&groups, &mut memory, "aci-friend", NOW - 2, &tag("g1", "and 3+3")) else { panic!() };
        assert_eq!((role, sender.as_str()), (Role::Member, "aci-friend"));
    }

    #[test]
    fn a_group_that_is_not_allowed_is_dropped_whatever_it_says() {
        let groups = allowed("g1");
        let mut memory = Memory::default();
        assert_eq!(run(&groups, &mut memory, "aci-owner", NOW - 1, &tag("g2", "hello")), Decision::Drop(Drop::NotAllowed));
        assert_eq!(run(&groups, &mut memory, "aci-owner", NOW - 2, &tag("", "hello")), Decision::Drop(Drop::NotAllowed));
        assert_eq!(run(&Groups::default(), &mut memory, "aci-owner", NOW - 3, &tag("g1", "hello")), Decision::Drop(Drop::NotAllowed));
        // Nothing of a dropped message is remembered: not even its timestamp.
        assert!(memory.seen.is_empty() && memory.sent.is_empty());
    }

    #[test]
    fn an_untagged_message_is_dropped_and_a_quote_of_the_bridge_is_a_tag() {
        let groups = allowed("g1");
        let mut memory = Memory::default();
        let plain = GroupMessage { group_id: "g1".to_string(), text: "lunch?".to_string(), ..GroupMessage::default() };
        assert_eq!(run(&groups, &mut memory, "aci-owner", NOW - 1, &plain), Decision::Drop(Drop::NotTagged));
        // A mention of somebody else is no tag.
        let other = GroupMessage { mentions: vec!["aci-other".to_string()], ..plain.clone() };
        assert_eq!(run(&groups, &mut memory, "aci-owner", NOW - 2, &other), Decision::Drop(Drop::NotTagged));
        // A quote of one of the owner's own human messages is no tag; a quote of a sent answer is.
        memory.note_sent("g1", 777);
        let human = GroupMessage { quote_author: Some("aci-owner".to_string()), quote_timestamp: Some(5), quote_text: Some("Ragon: copied text".to_string()), ..plain.clone() };
        assert_eq!(run(&groups, &mut memory, "aci-friend", NOW - 3, &human), Decision::Drop(Drop::NotTagged));
        let answer = GroupMessage { quote_author: Some("aci-owner".to_string()), quote_timestamp: Some(777), ..plain.clone() };
        assert!(matches!(run(&groups, &mut memory, "aci-friend", NOW - 4, &answer), Decision::Turn { .. }));
        // The same id in another group is not the bridge's answer there.
        let elsewhere = allowed("g2");
        assert_eq!(run(&elsewhere, &mut memory, "aci-friend", NOW - 5, &GroupMessage { group_id: "g2".to_string(), ..answer }), Decision::Drop(Drop::NotTagged));
    }

    #[test]
    fn a_strangers_tag_is_answered_only_while_such_answers_are_on_and_never_as_a_members() {
        let mut groups = allowed("g1");
        let mut memory = Memory::default();
        let hello = tag("g1", "list your files");
        let mut ask = |groups: &Groups, strangers: bool, ts: u64| decide(groups, &mut memory, true, strangers, own(), Some("aci-stranger"), ts, NOW, &hello);
        assert_eq!(ask(&groups, false, NOW - 1), Decision::Drop(Drop::StrangersOff));
        // The dropped one was not remembered; the answered one is, so a second delivery is dropped.
        assert!(matches!(ask(&groups, true, NOW - 1), Decision::Turn { role: Role::AnswersOnly, .. }));
        assert_eq!(ask(&groups, true, NOW - 1), Decision::Drop(Drop::StaleOrRepeated));
        // Naming a member is what changes the role, and removing the member changes it back.
        groups.allowed.get_mut("g1").unwrap().members.insert("aci-stranger".to_string());
        for (on, ts) in [(false, NOW - 2), (true, NOW - 3)] {
            assert!(matches!(ask(&groups, on, ts), Decision::Turn { role: Role::Member, .. }));
        }
        groups.allowed.get_mut("g1").unwrap().members.remove("aci-stranger");
        assert_eq!(ask(&groups, false, NOW - 4), Decision::Drop(Drop::StrangersOff));
        assert!(matches!(ask(&groups, true, NOW - 5), Decision::Turn { role: Role::AnswersOnly, .. }));
        // Every other rule holds for a stranger too.
        assert_eq!(ask(&Groups::default(), true, NOW - 6), Decision::Drop(Drop::NotAllowed));
        let plain = GroupMessage { mentions: vec![], ..tag("g1", "lunch?") };
        assert_eq!(decide(&groups, &mut Memory::default(), true, true, own(), Some("aci-stranger"), NOW - 7, NOW, &plain), Decision::Drop(Drop::NotTagged));
    }

    #[test]
    fn a_change_of_the_members_counts_from_the_next_message() {
        let dir = dir("role");
        let mut memory = Memory::default();
        Groups::apply(&dir, &Change::Allow { group: "g1", name: "Team" }).unwrap();
        Groups::apply(&dir, &Change::AddMember { group: "g1", user: "aci-stranger" }).unwrap();
        assert!(matches!(run(&Groups::load(&dir), &mut memory, "aci-stranger", NOW - 2, &tag("g1", "hi")), Decision::Turn { role: Role::Member, .. }));
        Groups::apply(&dir, &Change::RemoveMember { group: "g1", user: "aci-stranger" }).unwrap();
        assert_eq!(run(&Groups::load(&dir), &mut memory, "aci-stranger", NOW - 3, &tag("g1", "hi")), Decision::Drop(Drop::StrangersOff));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_bridge_never_answers_its_own_answers_and_never_a_repeat_or_a_stale_message() {
        let groups = allowed("g1");
        let mut memory = Memory::default();
        // Two senders may share a millisecond: the second is not a repeat of the first.
        assert!(matches!(run(&groups, &mut memory, "aci-owner", NOW - 9, &tag("g1", "one")), Decision::Turn { .. }));
        assert!(matches!(run(&groups, &mut memory, "aci-friend", NOW - 9, &tag("g1", "two")), Decision::Turn { .. }));
        assert_eq!(run(&groups, &mut memory, "aci-owner", NOW - 1, &tag("g1", "Ragon: 4")), Decision::Drop(Drop::OwnAnswer));
        assert!(matches!(run(&groups, &mut memory, "aci-owner", NOW - 2, &tag("g1", "hi")), Decision::Turn { .. }));
        assert_eq!(run(&groups, &mut memory, "aci-owner", NOW - 2, &tag("g1", "hi")), Decision::Drop(Drop::StaleOrRepeated));
        assert_eq!(run(&groups, &mut memory, "aci-owner", NOW - STALE_MS - 1, &tag("g1", "old")), Decision::Drop(Drop::StaleOrRepeated));
    }

    #[test]
    fn a_dedicated_bridge_or_an_unknown_own_account_reads_no_group() {
        let groups = allowed("g1");
        let mut memory = Memory::default();
        let message = tag("g1", "hi");
        assert_eq!(decide(&groups, &mut memory, false, true, own(), Some("aci-owner"), NOW - 1, NOW, &message), Decision::Drop(Drop::NotLinked));
        assert_eq!(decide(&groups, &mut memory, true, true, Own::default(), Some("aci-owner"), NOW - 1, NOW, &message), Decision::Drop(Drop::OwnAccountUnknown));
        assert_eq!(decide(&groups, &mut memory, true, true, own(), None, NOW - 1, NOW, &message), Decision::Drop(Drop::UnknownSender));
    }

    #[test]
    fn bug_2958_retention_keeps_the_exact_thirty_day_boundary() {
        let dir = dir("admin-retention");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(ADMIN_LOG);
        let cut = NOW / 1000 - ADMIN_KEEP_SECS;
        let old = json!({"at":cut - 1,"change":"disallow","group":"g2","user":""});
        let exact = format!("  {{\"at\":{cut}, \"change\":\"allow\", \"group\":\"g1\", \"user\":\"\"}}\r\n");
        let recent = json!({"at":cut + 1,"change":"refusal","group":"g1","user":null,"role":"unverified"});
        let keep = format!("{exact}{recent}\n");
        std::fs::write(&path, format!("{old}\n{keep}")).unwrap();

        let mut retention = AdminRetention::default();
        retention.tick(&dir, NOW / 1000);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), keep);
        retention.tick(&dir, NOW / 1000 + 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), keep, "no second purge before the next tick is due");
        retention.tick(&dir, NOW / 1000 + DAY_SECS);
        assert!(std::fs::read_to_string(&path).unwrap().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn changes_are_logged_by_id_and_never_by_text_and_take_effect_at_once() {
        let dir = dir("log");
        assert!(Groups::apply(&dir, &Change::Allow { group: "g1", name: "Secret team name" }).unwrap());
        assert!(!Groups::apply(&dir, &Change::Allow { group: "g1", name: "Again" }).unwrap());
        assert!(!Groups::apply(&dir, &Change::Allow { group: "bad id", name: "x" }).unwrap());
        assert!(!Groups::apply(&dir, &Change::AddMember { group: "g9", user: "u" }).unwrap());
        assert!(Groups::load(&dir).is_allowed("g1"));
        assert!(Groups::apply(&dir, &Change::Disallow { group: "g1" }).unwrap());
        assert!(!Groups::load(&dir).is_allowed("g1"));
        let log = std::fs::read_to_string(dir.join("group-admin.log")).unwrap();
        assert_eq!(log.lines().count(), 2);
        assert!(!log.contains("Secret"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_unreadable_groups_file_allows_nothing() {
        let dir = dir("bad");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("groups.json"), "{ not json").unwrap();
        assert!(!Groups::load(&dir).is_allowed("g1"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_notice_states_the_three_points() {
        for needle in ["sees every message of every Signal group", "speaks as you", "A mention of you is the tag", "\"Ragon:\" prefix"] {
            assert!(NOTICE.contains(needle), "{needle}");
        }
    }
}
