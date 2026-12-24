//! The records of the nodes that this machine has paired, as `NodePairing` and `KeyAccounts`
//! (dreamference/node/) keep them: `~/.config/dreamference/nodes/<id>.json`. Either program may read
//! what the other wrote.
//!
//! A record is there from before the key is sent until the node has given the key back. Until the node
//! has answered through the key it says `"unconfirmed": true`: the node may have the key, and nothing
//! but another pairing or the end of this one may use it ([`is_paired`]). It stays also after its own
//! account gave the key back, for the other accounts that may have it.

use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::node_pairing::{PENDING_ALIAS, host_alias, is_node_id, pin_host_keys, pinned, without_alias};

pub(crate) type Entry = Map<String, Value>;

const UNCONFIRMED: &str = "unconfirmed";
/// Random; it tells two pairings of one node apart. An earlier release wrote none.
const MEMBERSHIP: &str = "membership";
const PAIRING_REQUEST: &str = "pairing_request";
/// The node's other accounts that may have this machine's key, each with the attempt that sent it.
const OTHER_ACCOUNTS: &str = "other_accounts";
/// The record's own account gave the key back; the record stays for the others.
const ENDED: [&str; 2] = ["unpair_confirmed", "wipe_confirmed"];
const WIPE_TOKEN: &str = "wipe_token";
/// `false` in a record that this release's Python wrote.
const OLD_WAY: &str = "old_way";
/// In the record of an older release's pairing once its node has answered through the key (#1871).
const CHECKED: &str = "checked_after_upgrade";
/// How a request ends that `check_old_pairing` held back; the reason follows.
pub(crate) const NOT_SENT: &str = "Nothing was sent: ";
/// How long a node may take to say who it is.
const CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Whether the account of this record can be asked for work (`KeyAccounts.own_state` is `CONFIRMED`): the
/// node answered through its key and did not give it back since. The web crate and the node monitor have
/// the same rule (`policy::unpaired_record`, `scan_pairings`).
pub(crate) fn is_paired(record: &Value) -> bool {
    record[UNCONFIRMED] != true && ENDED.iter().all(|key| record[*key] != true)
}

pub(crate) fn text<'a>(entry: &'a Entry, key: &str) -> &'a str {
    entry.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// Whether the record's own account gave the key back.
pub(crate) fn own_ended(entry: &Entry) -> bool {
    ENDED.iter().any(|key| entry.get(*key).is_some_and(|value| value == true))
}

/// Whether two records are of one pairing. Two without a membership are.
pub(crate) fn same_pairing(one: &Entry, other: &Entry) -> bool {
    [MEMBERSHIP, PAIRING_REQUEST].iter().all(|key| one.get(*key) == other.get(*key))
}

/// Whether an older release saved the pairing and its node was not checked since (`KeyAccounts.unchecked`).
fn unchecked(entry: &Entry) -> bool {
    let is = |key: &str, value: bool| entry.get(key).is_some_and(|found| *found == value);
    !entry.contains_key(MEMBERSHIP) && !is(OLD_WAY, false) && !is(CHECKED, true)
}

/// Whether two records of one pairing name the same account and the same way to it (`KeyAccounts.same_way`).
fn same_way(one: &Entry, other: &Entry) -> bool {
    let way = |entry: &Entry| {
        let fixed = entry.get("address_fixed").is_some_and(|fixed| *fixed == true);
        let port = entry.get("ssh_port").and_then(Value::as_u64).filter(|port| *port != 0).unwrap_or(22);
        let words = [text(entry, "user"), text(entry, "overlay_name"), if fixed { text(entry, "address") } else { "" }];
        (port, words.map(String::from))
    };
    same_pairing(one, other) && way(one) == way(other)
}

/// Whether `said` is an id as a node writes it: a UUID in lower case.
fn is_written_id(said: &str) -> bool {
    said.len() == 36
        && said.bytes().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
        })
}

/// The one check that every sender of this program makes before it sends a paired node anything
/// (`NodePairing.check_old_pairing`). A pairing of an older release is asked for its node's id first,
/// once. Only the id of another machine ends its confirmation; a node that says nothing stays paired
/// and is asked again next time. The answer counts for the record that was asked and for no other.
/// `chosen` is the record by which the sender found `address`. The reason when nothing may be sent.
pub(crate) fn check_old_pairing(home: &Path, node: &str, chosen: &Entry, address: &str) -> std::result::Result<(), String> {
    let records = Records::new(home);
    let key = || std::fs::read_to_string(format!("{}.pub", crate::node_pairing::key_path(home).display())).unwrap_or_default();
    let stored = || records.stored(node).map_err(|error| format!("{NOT_SENT}{error}"));
    let changed = |name: &str| format!("{NOT_SENT}the pairing of {name} was removed or made again while the node was asked for its id. Try again.");
    let Some(asked) = stored()? else { return Err(changed(node)) };
    if !unchecked(&asked) {
        return Ok(());
    }
    let name = text(&asked, "name");
    let unconfirmed = || {
        format!(
            "{NOT_SENT}the pairing of {name} is not confirmed: another machine answered through its key. Pair it again, or end it with \
             `ragon node unpair {node}`."
        )
    };
    if asked.get(UNCONFIRMED).is_some_and(|value| *value == true) {
        return Err(unconfirmed());
    }
    if !same_way(chosen, &asked) {
        return Err(changed(name));
    }
    let port = asked.get("ssh_port").and_then(Value::as_u64).and_then(|port| u16::try_from(port).ok()).filter(|port| *port != 0).unwrap_or(22);
    let key_then = key();
    let answer = crate::node_pairing::ask(home, &format!("{}@{address}", text(&asked, "user")), node, port, "info", CHECK_TIMEOUT);
    let said = answer.stdout.lines().find(|line| line.starts_with('{')).filter(|_| answer.code == 0);
    let said = said.and_then(crate::node_pairing::reported_node).unwrap_or_default();
    let failed = |error: Error| format!("{NOT_SENT}{error}");
    let _lock = records.change_lock(node).map_err(failed)?;
    let same = |now: &Entry| same_way(now, &asked) && [WIPE_TOKEN, ENDED[0], ENDED[1]].iter().all(|key| now.get(*key) == asked.get(*key));
    let Some(mut now) = stored()?.filter(same).filter(|_| key() == key_then) else { return Err(changed(name)) };
    // Of two checks at one time the first one that proves something counts.
    if !unchecked(&now) {
        return Ok(());
    }
    if now.get(UNCONFIRMED).is_some_and(|value| *value == true) {
        return Err(unconfirmed());
    }
    if said == node {
        now.insert(CHECKED.into(), true.into());
        return records.save(&now).map_err(failed);
    }
    if is_written_id(&said) {
        now.insert(UNCONFIRMED.into(), true.into());
        records.save(&now).map_err(failed)?;
        return Err(unconfirmed());
    }
    let why = answer.stderr.trim().lines().last().unwrap_or("its answer does not carry its id").to_string();
    Err(format!("{NOT_SENT}{name} was paired by an older release and did not say who it is: {why}"))
}

fn others(entry: &Entry) -> Entry {
    entry.get(OTHER_ACCOUNTS).and_then(Value::as_object).cloned().unwrap_or_default()
}

/// Whether another account's record names this one as an account that may have the key.
pub(crate) fn names_other(entry: &Entry, user: &str) -> bool {
    others(entry).contains_key(user)
}

fn with_others(entry: &mut Entry, others: Entry) {
    entry.remove(OTHER_ACCOUNTS);
    if !others.is_empty() {
        entry.insert(OTHER_ACCOUNTS.into(), others.into());
    }
}

/// Each account that may have the key, the record's own first. The record stays for them.
pub(crate) fn may_have(entry: &Entry) -> Vec<String> {
    let own = Some(text(entry, "user")).filter(|user| !user.is_empty() && !own_ended(entry));
    let others = others(entry);
    own.map(String::from).into_iter().chain(others.keys().filter(|user| Some(user.as_str()) != own).cloned()).collect()
}

/// The key is about to be sent to the attempt's account.
fn sent(entry: &mut Entry, attempt: &Entry) {
    let user = text(attempt, "user");
    if may_have(entry).iter().any(|one| one == user) {
        return;
    }
    let mut noted = others(entry);
    if text(entry, "user") == user {
        // Its key was gone, so nothing is left of the pairing that it was confirmed by.
        *entry = attempt.clone();
        with_others(entry, noted);
        return;
    }
    noted.insert(user.into(), text(attempt, MEMBERSHIP).into());
    with_others(entry, noted);
}

/// The attempt certainly left no key; one that an attempt before it left may still be there.
fn not_taken(entry: &mut Entry, attempt: &Entry, before: Option<&Entry>) {
    let (user, mut noted) = (text(attempt, "user"), others(entry));
    if let Some(sender) = noted.get(user) {
        if sender == text(attempt, MEMBERSHIP) {
            noted.remove(user);
        }
        with_others(entry, noted);
    } else if text(entry, "user") != user {
    } else if same_pairing(entry, attempt) {
        entry.insert(ENDED[0].into(), true.into());
    } else if let Some(before) = before.filter(|before| same_pairing(entry, before)) {
        for key in ENDED {
            if let Some(value) = before.get(key) {
                entry.insert(key.into(), value.clone());
            }
        }
    }
}

/// The node said that the attempt's account does not have the key any more.
fn taken_back(entry: &mut Entry, attempt: &Entry) {
    let (user, mut noted) = (text(attempt, "user"), others(entry));
    if noted.remove(user).is_some() {
        with_others(entry, noted);
    } else if text(entry, "user") == user && same_pairing(entry, attempt) && entry.get(WIPE_TOKEN) == attempt.get(WIPE_TOKEN) {
        entry.insert(ENDED[0].into(), true.into());
    }
}

/// The folder of the records.
pub(crate) struct Records {
    dir: PathBuf,
}

impl Records {
    pub fn new(home: &Path) -> Records {
        Records { dir: crate::node_pairing::nodes_dir(home) }
    }

    fn known_hosts(&self) -> PathBuf {
        self.dir.join("known_hosts")
    }

    fn pins(&self) -> Result<String> {
        match std::fs::read_to_string(self.known_hosts()) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(String::new()),
            read => read,
        }
    }

    fn change_pins(&self, change: impl FnOnce(&str) -> String) -> Result<()> {
        let lock = open_lock(&self.dir.join("known_hosts.lock"))?;
        lock.lock()?;
        let before = self.pins()?;
        let now = change(&before);
        if now.lines().eq(before.lines()) { Ok(()) } else { crate::node_pairing::write_private(&self.known_hosts(), &now) }
    }

    pub fn is_pinned(&self, node: &str) -> Result<bool> {
        Ok(!pinned(&self.pins()?, &host_alias(node)).is_empty())
    }

    /// Forgets the host key of an attempt that stopped before it knew its node, perhaps another machine's.
    pub fn drop_pending_pin(&self) -> Result<()> {
        self.change_pins(|known| without_alias(known, PENDING_ALIAS))
    }

    /// Whether the login that asked a node for its id has saved the node's host key.
    pub fn has_pending_pin(&self) -> Result<bool> {
        Ok(!pinned(&self.pins()?, PENDING_ALIAS).is_empty())
    }

    /// Saves the host key that the node had while it was asked for its id; the reason when another one is
    /// saved for it.
    pub fn pin(&self, node: &str) -> Result<std::result::Result<(), String>> {
        let mut refused = Ok(());
        self.change_pins(|known| {
            let rest = without_alias(known, PENDING_ALIAS);
            match pin_host_keys(&rest, node, &pinned(known, PENDING_ALIAS)) {
                Ok(now) => now.unwrap_or(rest),
                Err(reason) => {
                    refused = Err(reason);
                    rest
                }
            }
        })?;
        Ok(refused)
    }

    fn path(&self, node: &str) -> Result<PathBuf> {
        if !is_node_id(node) {
            return Err(Error::new(ErrorKind::InvalidInput, format!("{node:?} is not a node id")));
        }
        Ok(self.dir.join(format!("{node}.json")))
    }

    /// The node's record; None without one that can be read as a record.
    pub fn stored(&self, node: &str) -> Result<Option<Entry>> {
        match std::fs::read(self.path(node)?) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Every record, by name, also those of nodes that only may have the key: to end or repeat them.
    pub fn on_record(&self) -> Vec<Entry> {
        let mut found: Vec<Entry> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "json"))
            .filter_map(|path| serde_json::from_slice(&std::fs::read(path).ok()?).ok())
            .collect();
        found.sort_by(|one, other| text(one, "name").cmp(text(other, "name")));
        found
    }

    fn save(&self, record: &Entry) -> Result<()> {
        let text = serde_json::to_string_pretty(record)?;
        crate::node_pairing::write_private(&self.path(text_of_node(record))?, &format!("{text}\n"))
    }

    /// Whether there is a file for the node's record, also one that cannot be read.
    pub fn has_file(&self, node: &str) -> bool {
        self.path(node).is_ok_and(|path| path.exists())
    }

    /// Whether `ragon-admin node remove` of this node is not finished (`NodePairing.removal_path`).
    pub fn removal_goes_on(&self, node: &str) -> bool {
        self.dir.join("removed").join(format!("{node}.json")).exists()
    }

    /// Held from before the key is sent until the pairing is saved or ended, and while one is removed
    /// (`NodePairing.member_lock`). `waits` is called when another one holds it.
    pub fn lock(&self, node: &str, waits: impl FnOnce()) -> Result<File> {
        let path = self.path(node)?.with_file_name(format!(".{node}.member.lock"));
        let lock = open_lock(&path)?;
        let mut waits = Some(waits);
        while lock.try_lock().is_err() {
            if let Some(waits) = waits.take() {
                waits();
            }
            if crate::node_pair_ends::broken_off() {
                return Err(Error::new(ErrorKind::Interrupted, "broken off"));
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        Ok(lock)
    }

    /// Held for a moment while a record is changed (`NodePairing.node_lock`). Nothing that asks a node runs
    /// inside it, and no other lock is taken in it.
    fn change_lock(&self, node: &str) -> Result<File> {
        let lock = open_lock(&self.path(node)?.with_file_name(format!(".{node}.lock")))?;
        lock.lock()?;
        Ok(lock)
    }

    /// Has the attempt on record before its key is sent. The record of an earlier pairing stays, and
    /// takes a note of the attempt's account.
    pub fn publish_provisional(&self, attempt: &mut Entry) -> Result<()> {
        attempt.insert(UNCONFIRMED.into(), true.into());
        attempt.insert(MEMBERSHIP.into(), format!("{:032x}", rand::random::<u128>()).into());
        let attempt = &*attempt;
        let _lock = self.change_lock(text_of_node(attempt))?;
        match self.stored(text_of_node(attempt))? {
            None => self.save(attempt),
            Some(before) => self.change(before, |entry| sent(entry, attempt)),
        }
    }

    /// Saves a pairing whose node answered through the key. It takes over each other account of the
    /// node that may still have the key.
    pub fn publish(&self, attempt: &Entry) -> Result<()> {
        let mut record = attempt.clone();
        record.remove(UNCONFIRMED);
        let _lock = self.change_lock(text_of_node(attempt))?;
        if let Some(kept) = self.stored(text_of_node(attempt))? {
            let mut noted = others(&kept);
            for user in may_have(&kept) {
                noted.entry(user).or_insert_with(|| text(&kept, MEMBERSHIP).into());
            }
            noted.remove(text(attempt, "user"));
            with_others(&mut record, noted);
        }
        self.save(&record)
    }

    pub fn note_not_taken(&self, attempt: &Entry, before: Option<&Entry>) -> Result<()> {
        self.note(attempt, |entry| not_taken(entry, attempt, before))
    }

    pub fn note_taken_back(&self, attempt: &Entry) -> Result<()> {
        self.note(attempt, |entry| taken_back(entry, attempt))
    }

    fn note(&self, attempt: &Entry, event: impl FnOnce(&mut Entry)) -> Result<()> {
        let _lock = self.change_lock(text_of_node(attempt))?;
        self.stored(text_of_node(attempt))?.map_or(Ok(()), |before| self.change(before, event))
    }

    fn change(&self, before: Entry, event: impl FnOnce(&mut Entry)) -> Result<()> {
        let mut now = before.clone();
        event(&mut now);
        if now == before { Ok(()) } else { self.save(&now) }
    }

    /// The one way in which a record goes, with all that was saved for its node; the record last, so that
    /// what stops halfway is done again (`NodePairing._drop_pairing`).
    pub fn drop_pairing(&self, node: &str) -> Result<()> {
        let record = self.path(node)?;
        remove(&self.dir.join("model-probe").join(format!("{node}.json")))?;
        // A removal that goes on asks the node, and needs its host key for that.
        if !self.removal_goes_on(node) {
            self.change_pins(|known| without_alias(known, &host_alias(node)))?;
        }
        let _lock = self.change_lock(node)?;
        remove(&record)
    }
}

fn remove(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn text_of_node(entry: &Entry) -> &str {
    text(entry, "node")
}

fn open_lock(path: &Path) -> Result<File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Windows locks no file that is open only for appending.
    File::options().read(true).write(true).create(true).truncate(false).open(path)
}
